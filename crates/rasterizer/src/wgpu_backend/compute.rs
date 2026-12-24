//! GPU compute pipelines and dispatch helpers for separable blur and color matrix passes.

use super::*;
use crate::backend::RasterError;
use std::sync::OnceLock;
use wgpu::util::DeviceExt;

/// Pixels one box blur invocation covers along the blur axis; matches
/// `BLUR_SEGMENT` in the WGSL below.
const BLUR_SEGMENT: u32 = 64;

const COMPUTE_WGSL: &str = r#"
struct BlurParams {
    width: u32,
    height: u32,
    radius: u32,
    axis: u32,
};

struct ColorMatrixParams {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
    row0: vec4<f32>,
    row1: vec4<f32>,
    row2: vec4<f32>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> blur_params: BlurParams;

// Pixels one invocation blurs along the blur axis. Each invocation sums the
// full window once, then slides it: one add and one subtract per pixel, so the
// cost per pixel barely depends on the radius. The radius grows with the
// frame size (sigma scales with it), which made the direct (2r + 1)-tap loop
// cost pixels x radius.
const BLUR_SEGMENT: i32 = 64;

// Byte value of the pixel `index` along the blur axis of `line`.
// Bit 1 of `blur_params.axis` selects edge-repeat clamping (matching
// `algo::blur::box_blur` for `BoxBlur` radius > 4); otherwise out-of-bounds
// taps are transparent zero (matching `tiny_skia` Gaussian/small box blur).
fn blur_tap(index: i32, line: i32, axis_len: i32, horizontal: bool, clamp_edge: bool) -> vec4<u32> {
    var clamped = index;
    if index < 0 || index >= axis_len {
        if !clamp_edge {
            return vec4<u32>(0u);
        }
        clamped = clamp(index, 0, axis_len - 1);
    }
    var coord = vec2<i32>(clamped, line);
    if !horizontal {
        coord = vec2<i32>(line, clamped);
    }
    let px = textureLoad(src_tex, coord, 0);
    return vec4<u32>(round(clamp(px, vec4<f32>(0.0), vec4<f32>(1.0)) * 255.0));
}

// Horizontal: gid.x is the segment and gid.y the row. Vertical: gid.x is the
// column and gid.y the segment, so neighbouring invocations read neighbouring
// pixels in both passes.
@compute @workgroup_size(8, 8, 1)
fn cs_box_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    let horizontal = (blur_params.axis & 1u) == 0u;
    let clamp_edge = (blur_params.axis & 2u) != 0u;
    var axis_len = i32(blur_params.width);
    var lines = blur_params.height;
    var segment = gid.x;
    var line = gid.y;
    if !horizontal {
        axis_len = i32(blur_params.height);
        lines = blur_params.width;
        segment = gid.y;
        line = gid.x;
    }
    let start = i32(segment) * BLUR_SEGMENT;
    if line >= lines || start >= axis_len {
        return;
    }
    let row = i32(line);
    let end = min(start + BLUR_SEGMENT, axis_len);
    let r = i32(blur_params.radius);
    let kernel = vec4<u32>(2u * blur_params.radius + 1u);
    var acc = vec4<u32>(0u);
    for (var i = start - r; i <= start + r; i = i + 1) {
        acc = acc + blur_tap(i, row, axis_len, horizontal, clamp_edge);
    }
    for (var i = start; i < end; i = i + 1) {
        let out_f = vec4<f32>(acc / kernel) / 255.0;
        var coord = vec2<i32>(i, row);
        if !horizontal {
            coord = vec2<i32>(row, i);
        }
        textureStore(dst_tex, coord, out_f);
        acc = acc + blur_tap(i + r + 1, row, axis_len, horizontal, clamp_edge) - blur_tap(i - r, row, axis_len, horizontal, clamp_edge);
    }
}

@group(0) @binding(0) var cm_src_tex: texture_2d<f32>;
@group(0) @binding(1) var cm_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> cm_params: ColorMatrixParams;

@compute @workgroup_size(8, 8, 1)
fn cs_color_matrix(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= cm_params.width || gid.y >= cm_params.height {
        return;
    }
    let px = textureLoad(cm_src_tex, vec2<i32>(gid.xy), 0);
    let rgb255 = px.rgb * 255.0;
    let a255 = px.a * 255.0;
    let r = clamp(round(dot(cm_params.row0.xyz, rgb255) + cm_params.row0.w * a255), 0.0, a255) / 255.0;
    let g = clamp(round(dot(cm_params.row1.xyz, rgb255) + cm_params.row1.w * a255), 0.0, a255) / 255.0;
    let b = clamp(round(dot(cm_params.row2.xyz, rgb255) + cm_params.row2.w * a255), 0.0, a255) / 255.0;
    textureStore(cm_dst_tex, vec2<i32>(gid.xy), vec4<f32>(r, g, b, px.a));
}
"#;

const LUT3D_WGSL: &str = r#"
struct Lut3dParams {
    width: u32,
    height: u32,
    lut_size: u32,
    tetrahedral: u32,
    domain_min: vec4<f32>,
    domain_max: vec4<f32>,
    amount: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0) var lut_src_tex: texture_2d<f32>;
@group(0) @binding(1) var lut_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> lut_params: Lut3dParams;
@group(0) @binding(3) var<storage, read> lut_table: array<vec4<f32>>;

fn lut_at(r: u32, g: u32, b: u32, n: u32) -> vec3<f32> {
    return lut_table[r + n * (g + n * b)].xyz;
}

@compute @workgroup_size(8, 8, 1)
fn cs_lut_3d(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= lut_params.width || gid.y >= lut_params.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    let px = textureLoad(lut_src_tex, coord, 0);
    let a = floor(clamp(px.a, 0.0, 1.0) * 255.0 + 0.5);
    if a <= 0.0 || lut_params.amount <= 0.0 {
        textureStore(lut_dst_tex, coord, px);
        return;
    }
    let inv_a = 1.0 / a;
    let src_rgb = clamp(px.rgb * (255.0 * inv_a), vec3<f32>(0.0), vec3<f32>(1.0));
    let n = lut_params.lut_size;
    let s = f32(n - 1u);
    let span = max(lut_params.domain_max.xyz - lut_params.domain_min.xyz, vec3<f32>(1e-6));
    let x = clamp((src_rgb - lut_params.domain_min.xyz) / span, vec3<f32>(0.0), vec3<f32>(1.0)) * s;
    let i = min(vec3<u32>(floor(x)), vec3<u32>(n - 2u));
    let f = x - vec3<f32>(i);

    let p000 = lut_at(i.x, i.y, i.z, n);
    let p100 = lut_at(i.x + 1u, i.y, i.z, n);
    let p010 = lut_at(i.x, i.y + 1u, i.z, n);
    let p001 = lut_at(i.x, i.y, i.z + 1u, n);
    let p110 = lut_at(i.x + 1u, i.y + 1u, i.z, n);
    let p101 = lut_at(i.x + 1u, i.y, i.z + 1u, n);
    let p011 = lut_at(i.x, i.y + 1u, i.z + 1u, n);
    let p111 = lut_at(i.x + 1u, i.y + 1u, i.z + 1u, n);

    var lut_out: vec3<f32>;
    if lut_params.tetrahedral != 0u {
        let fx = f.x;
        let fy = f.y;
        let fz = f.z;
        if fx >= fy {
            if fy >= fz {
                lut_out = p000 + fx * (p100 - p000) + fy * (p110 - p100) + fz * (p111 - p110);
            } else if fx >= fz {
                lut_out = p000 + fx * (p100 - p000) + fz * (p101 - p100) + fy * (p111 - p101);
            } else {
                lut_out = p000 + fz * (p001 - p000) + fx * (p101 - p001) + fy * (p111 - p101);
            }
        } else if fx >= fz {
            lut_out = p000 + fy * (p010 - p000) + fx * (p110 - p010) + fz * (p111 - p110);
        } else if fy >= fz {
            lut_out = p000 + fy * (p010 - p000) + fz * (p011 - p010) + fx * (p111 - p011);
        } else {
            lut_out = p000 + fz * (p001 - p000) + fy * (p011 - p001) + fx * (p111 - p011);
        }
    } else {
        let c00 = mix(p000, p100, f.x);
        let c10 = mix(p010, p110, f.x);
        let c01 = mix(p001, p101, f.x);
        let c11 = mix(p011, p111, f.x);
        lut_out = mix(mix(c00, c10, f.y), mix(c01, c11, f.y), f.z);
    }

    let amt = clamp(lut_params.amount, 0.0, 1.0);
    let blended = (src_rgb + (clamp(lut_out, vec3<f32>(0.0), vec3<f32>(1.0)) - src_rgb) * amt) * a;
    let out_rgb = clamp(floor(blended + 0.5), vec3<f32>(0.0), vec3<f32>(a)) / 255.0;
    textureStore(lut_dst_tex, coord, vec4<f32>(out_rgb, a / 255.0));
}
"#;

const RESAMPLE_WGSL: &str = r#"
struct ResampleParams {
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
    mode: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var rs_src_tex: texture_2d<f32>;
@group(0) @binding(1) var rs_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> rs_params: ResampleParams;

fn load_clamped(x: i32, y: i32) -> vec4<f32> {
    let cx = clamp(x, 0, i32(rs_params.src_width) - 1);
    let cy = clamp(y, 0, i32(rs_params.src_height) - 1);
    return textureLoad(rs_src_tex, vec2<i32>(cx, cy), 0) * 255.0;
}

fn catmull_rom(d: f32) -> f32 {
    let t = abs(d);
    if t < 1.0 {
        return (1.5 * t - 2.5) * t * t + 1.0;
    } else if t < 2.0 {
        return ((-0.5 * t + 2.5) * t - 4.0) * t + 2.0;
    }
    return 0.0;
}

@compute @workgroup_size(8, 8, 1)
fn cs_resample(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= rs_params.dst_width || gid.y >= rs_params.dst_height {
        return;
    }
    let sx = (f32(gid.x) + 0.5) * (f32(rs_params.src_width) / f32(rs_params.dst_width)) - 0.5;
    let sy = (f32(gid.y) + 0.5) * (f32(rs_params.src_height) / f32(rs_params.dst_height)) - 0.5;
    let cx = clamp(sx, 0.0, f32(rs_params.src_width - 1u));
    let cy = clamp(sy, 0.0, f32(rs_params.src_height - 1u));
    let x0 = i32(floor(cx));
    let y0 = i32(floor(cy));
    let fx = cx - f32(x0);
    let fy = cy - f32(y0);

    var val: vec4<f32>;
    if rs_params.mode != 0u {
        var acc = vec4<f32>(0.0);
        for (var j = -1; j <= 2; j = j + 1) {
            let wy = catmull_rom(f32(j) - fy);
            for (var i = -1; i <= 2; i = i + 1) {
                let wx = catmull_rom(f32(i) - fx);
                acc = acc + load_clamped(x0 + i, y0 + j) * (wx * wy);
            }
        }
        val = acc;
    } else {
        let p00 = load_clamped(x0, y0);
        let p10 = load_clamped(x0 + 1, y0);
        let p01 = load_clamped(x0, y0 + 1);
        let p11 = load_clamped(x0 + 1, y0 + 1);
        let top = mix(p00, p10, fx);
        let bot = mix(p01, p11, fx);
        val = mix(top, bot, fy);
    }
    let a = clamp(floor(clamp(val.a, 0.0, 255.0) + 0.5), 0.0, 255.0);
    let rgb = clamp(floor(clamp(val.rgb, vec3<f32>(0.0), vec3<f32>(a)) + 0.5), vec3<f32>(0.0), vec3<f32>(a));
    textureStore(rs_dst_tex, vec2<i32>(gid.xy), vec4<f32>(rgb, a) / 255.0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct BlurUniforms {
    width: u32,
    height: u32,
    radius: u32,
    axis: u32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ColorMatrixUniforms {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
    row0: [f32; 4],
    row1: [f32; 4],
    row2: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Lut3dUniforms {
    width: u32,
    height: u32,
    lut_size: u32,
    tetrahedral: u32,
    domain_min: [f32; 4],
    domain_max: [f32; 4],
    amount: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
}

const APPLY_MASK_WGSL: &str = r#"
struct ApplyMaskParams {
    width: u32,
    height: u32,
    mode: u32,
    _pad0: u32,
};

@group(0) @binding(0) var am_src_tex: texture_2d<f32>;
@group(0) @binding(1) var am_mask_tex: texture_2d<f32>;
@group(0) @binding(2) var am_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(3) var<uniform> am_params: ApplyMaskParams;

@compute @workgroup_size(8, 8, 1)
fn cs_apply_mask(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= am_params.width || gid.y >= am_params.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    let src = textureLoad(am_src_tex, coord, 0);
    let mpx = textureLoad(am_mask_tex, coord, 0);
    var factor: f32;
    switch am_params.mode {
        case 1u: {
            // AlphaInverted
            factor = 1.0 - clamp(mpx.a, 0.0, 1.0);
        }
        case 2u: {
            // Luminance (matches tiny-skia MaskType::Luminance on premultiplied bytes)
            factor = clamp(dot(mpx.rgb, vec3<f32>(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
        }
        case 3u: {
            // LuminanceInverted (matches tiny_skia_backend::render_node)
            if mpx.a <= 0.0 {
                factor = 1.0;
            } else {
                let inv_rgb = vec3<f32>(1.0) - clamp(mpx.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
                factor = clamp(dot(inv_rgb, vec3<f32>(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
            }
        }
        default: {
            // Alpha
            factor = clamp(mpx.a, 0.0, 1.0);
        }
    }
    textureStore(am_dst_tex, coord, src * factor);
}
"#;

const EXTRA_FX_WGSL: &str = r#"
struct ShadowTintParams {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
    // r, g, b, a in 0..=1
    color: vec4<f32>,
};

@group(0) @binding(0) var st_src_tex: texture_2d<f32>;
@group(0) @binding(1) var st_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> st_params: ShadowTintParams;

@compute @workgroup_size(8, 8, 1)
fn cs_shadow_tint(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= st_params.width || gid.y >= st_params.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    let src_a = clamp(textureLoad(st_src_tex, coord, 0).a, 0.0, 1.0);
    let alpha = floor(src_a * st_params.color.a * 255.0) / 255.0;
    let rgb = floor(st_params.color.rgb * alpha * 255.0) / 255.0;
    textureStore(st_dst_tex, coord, vec4<f32>(rgb, alpha));
}

struct ChromaticAberrationParams {
    width: u32,
    height: u32,
    dx: f32,
    dy: f32,
};

@group(0) @binding(0) var ca_src_tex: texture_2d<f32>;
@group(0) @binding(1) var ca_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> ca_params: ChromaticAberrationParams;

fn ca_sample_channel(x: f32, y: f32, w: i32, h: i32, ch: u32) -> f32 {
    if x < 0.0 || x > f32(w - 1) || y < 0.0 || y > f32(h - 1) {
        return 0.0;
    }
    let x0 = i32(floor(x));
    let y0 = i32(floor(y));
    let x1 = min(x0 + 1, w - 1);
    let y1 = min(y0 + 1, h - 1);
    let fx = x - floor(x);
    let fy = y - floor(y);
    let p00 = textureLoad(ca_src_tex, vec2<i32>(x0, y0), 0)[ch];
    let p10 = textureLoad(ca_src_tex, vec2<i32>(x1, y0), 0)[ch];
    let p01 = textureLoad(ca_src_tex, vec2<i32>(x0, y1), 0)[ch];
    let p11 = textureLoad(ca_src_tex, vec2<i32>(x1, y1), 0)[ch];
    let top = p00 * (1.0 - fx) + p10 * fx;
    let bot = p01 * (1.0 - fx) + p11 * fx;
    return top * (1.0 - fy) + bot * fy;
}

@compute @workgroup_size(8, 8, 1)
fn cs_chromatic_aberration(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= ca_params.width || gid.y >= ca_params.height {
        return;
    }
    let w = i32(ca_params.width);
    let h = i32(ca_params.height);
    let fx = f32(gid.x);
    let fy = f32(gid.y);
    let center = textureLoad(ca_src_tex, vec2<i32>(gid.xy), 0);
    let a_r = ca_sample_channel(fx - ca_params.dx, fy - ca_params.dy, w, h, 3u);
    let a_g = center.a;
    let a_b = ca_sample_channel(fx + ca_params.dx, fy + ca_params.dy, w, h, 3u);
    let alpha = max(max(a_r, a_g), a_b);
    if alpha <= 0.0 {
        textureStore(ca_dst_tex, vec2<i32>(gid.xy), vec4<f32>(0.0));
        return;
    }
    let r = clamp(ca_sample_channel(fx - ca_params.dx, fy - ca_params.dy, w, h, 0u), 0.0, alpha);
    let g = clamp(center.g, 0.0, alpha);
    let b = clamp(ca_sample_channel(fx + ca_params.dx, fy + ca_params.dy, w, h, 2u), 0.0, alpha);
    textureStore(ca_dst_tex, vec2<i32>(gid.xy), vec4<f32>(r, g, b, clamp(alpha, 0.0, 1.0)));
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ShadowTintUniforms {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ChromaticAberrationUniforms {
    width: u32,
    height: u32,
    dx: f32,
    dy: f32,
}

pub(crate) struct ExtraFxPipelines {
    pub(crate) shadow_tint_pipeline: wgpu::ComputePipeline,
    pub(crate) chromatic_aberration_pipeline: wgpu::ComputePipeline,
}

const PHOTO_FX_WGSL: &str = r#"
struct DistortParams {
    width: u32,
    height: u32,
    mode: u32,
    _pad0: u32,
    param0: f32,
    param1: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0) var dist_src_tex: texture_2d<f32>;
@group(0) @binding(1) var dist_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> dist_params: DistortParams;

fn load_straight_clamped(tex: texture_2d<f32>, x: i32, y: i32, w: i32, h: i32) -> vec4<f32> {
    let cx = clamp(x, 0, w - 1);
    let cy = clamp(y, 0, h - 1);
    let px = textureLoad(tex, vec2<i32>(cx, cy), 0);
    if px.a <= 0.0 {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(clamp(px.rgb / px.a, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(px.a, 0.0, 1.0));
}

fn sample_straight_repeat(tex: texture_2d<f32>, sx: f32, sy: f32, w: i32, h: i32) -> vec4<f32> {
    let fx0 = sx - 0.5;
    let fy0 = sy - 0.5;
    let x0 = i32(floor(fx0));
    let y0 = i32(floor(fy0));
    let tx = fx0 - floor(fx0);
    let ty = fy0 - floor(fy0);
    let p00 = load_straight_clamped(tex, x0, y0, w, h);
    let p10 = load_straight_clamped(tex, x0 + 1, y0, w, h);
    let p01 = load_straight_clamped(tex, x0, y0 + 1, w, h);
    let p11 = load_straight_clamped(tex, x0 + 1, y0 + 1, w, h);
    let w00 = (1.0 - tx) * (1.0 - ty);
    let w10 = tx * (1.0 - ty);
    let w01 = (1.0 - tx) * ty;
    let w11 = tx * ty;
    let a = p00.a * w00 + p10.a * w10 + p01.a * w01 + p11.a * w11;
    if a <= 0.0 {
        return vec4<f32>(0.0);
    }
    let rgb_pre = p00.rgb * (p00.a * w00) + p10.rgb * (p10.a * w10) + p01.rgb * (p01.a * w01) + p11.rgb * (p11.a * w11);
    return vec4<f32>(clamp(rgb_pre, vec3<f32>(0.0), vec3<f32>(a)), clamp(a, 0.0, 1.0));
}

fn sphere_1d(rn: f32, a: f32) -> f32 {
    var mapped: f32;
    if a >= 0.0 {
        mapped = asin(clamp(rn, 0.0, 1.0)) * 2.0 / 3.14159265;
    } else {
        mapped = sin(rn * 1.57079633);
    }
    return rn + abs(a) * (mapped - rn);
}

@compute @workgroup_size(8, 8, 1)
fn cs_distort(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= dist_params.width || gid.y >= dist_params.height {
        return;
    }
    let w = i32(dist_params.width);
    let h = i32(dist_params.height);
    let wf = f32(dist_params.width);
    let hf = f32(dist_params.height);
    let cx = wf * 0.5;
    let cy = hf * 0.5;
    let rr = min(wf, hf) * 0.5;
    let x = f32(gid.x) + 0.5;
    let y = f32(gid.y) + 0.5;
    let dx = x - cx;
    let dy = y - cy;
    var sx = x;
    var sy = y;
    switch dist_params.mode {
        case 1u: {
            // Pinch
            let r = sqrt(dx * dx + dy * dy);
            if r > 0.0 && r < rr {
                let rs = rr * pow(r / rr, 1.0 - dist_params.param0 * 0.5);
                sx = cx + dx * rs / r;
                sy = cy + dy * rs / r;
            }
        }
        case 2u: {
            // Spherize (Normal)
            let r = sqrt(dx * dx + dy * dy);
            if r > 0.0 && r < rr {
                let rs = rr * sphere_1d(r / rr, dist_params.param0);
                sx = cx + dx * rs / r;
                sy = cy + dy * rs / r;
            }
        }
        case 3u: {
            // Ripple
            let amp = dist_params.param0;
            let len = max(dist_params.param1, 1.0);
            sx = x + amp * sin(6.28318531 * y / len);
            sy = y + amp * sin(6.28318531 * x / len);
        }
        default: {
            // Twirl
            let r = sqrt(dx * dx + dy * dy);
            if r < rr && rr > 0.0 {
                let t = dist_params.param0 * (1.0 - r / rr);
                let s = sin(t);
                let c = cos(t);
                sx = cx + dx * c - dy * s;
                sy = cy + dx * s + dy * c;
            }
        }
    }
    textureStore(dist_dst_tex, vec2<i32>(gid.xy), sample_straight_repeat(dist_src_tex, sx, sy, w, h));
}

struct GaussianParams {
    width: u32,
    height: u32,
    radius: u32,
    vertical: u32,
    sigma: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0) var gb_src_tex: texture_2d<f32>;
@group(0) @binding(1) var gb_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> gb_params: GaussianParams;

@compute @workgroup_size(8, 8, 1)
fn cs_gaussian_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= gb_params.width || gid.y >= gb_params.height {
        return;
    }
    let w = i32(gb_params.width);
    let h = i32(gb_params.height);
    let r = i32(gb_params.radius);
    let sigma = max(gb_params.sigma, 0.05);
    let inv_2s2 = 0.5 / (sigma * sigma);
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var i = -r; i <= r; i = i + 1) {
        let wt = exp(-f32(i * i) * inv_2s2);
        wsum = wsum + wt;
        var coord = vec2<i32>(i32(gid.x) + i, i32(gid.y));
        if gb_params.vertical != 0u {
            coord = vec2<i32>(i32(gid.x), i32(gid.y) + i);
        }
        if coord.x >= 0 && coord.x < w && coord.y >= 0 && coord.y < h {
            acc = acc + textureLoad(gb_src_tex, coord, 0) * wt;
        }
    }
    textureStore(gb_dst_tex, vec2<i32>(gid.xy), acc / max(wsum, 1e-6));
}

struct SurfaceBlurParams {
    width: u32,
    height: u32,
    radius: u32,
    _pad0: u32,
    threshold: f32,
    _pad1: f32,
    _pad2: f32,
    _pad3: f32,
};

@group(0) @binding(0) var sb_src_tex: texture_2d<f32>;
@group(0) @binding(1) var sb_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> sb_params: SurfaceBlurParams;

@compute @workgroup_size(8, 8, 1)
fn cs_surface_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= sb_params.width || gid.y >= sb_params.height {
        return;
    }
    let w = i32(sb_params.width);
    let h = i32(sb_params.height);
    let coord = vec2<i32>(gid.xy);
    let center_raw = textureLoad(sb_src_tex, coord, 0);
    if center_raw.a <= 0.0 {
        textureStore(sb_dst_tex, coord, vec4<f32>(0.0));
        return;
    }
    let c0 = clamp(center_raw.rgb / center_raw.a, vec3<f32>(0.0), vec3<f32>(1.0));
    let r = i32(sb_params.radius);
    let t = max(sb_params.threshold, 1e-4);
    var acc = vec3<f32>(0.0);
    var wsum = vec3<f32>(0.0);
    for (var dy = -r; dy <= r; dy = dy + 1) {
        let yy = coord.y + dy;
        for (var dx = -r; dx <= r; dx = dx + 1) {
            let xx = coord.x + dx;
            if xx < 0 || xx >= w || yy < 0 || yy >= h {
                continue;
            }
            let p_raw = textureLoad(sb_src_tex, vec2<i32>(xx, yy), 0);
            if p_raw.a <= 0.0 {
                continue;
            }
            let v = clamp(p_raw.rgb / p_raw.a, vec3<f32>(0.0), vec3<f32>(1.0));
            let wt = max(vec3<f32>(0.0), vec3<f32>(1.0) - abs(v - c0) / t);
            acc = acc + v * wt;
            wsum = wsum + wt;
        }
    }
    let out_rgb = select(c0, acc / max(wsum, vec3<f32>(1e-6)), wsum > vec3<f32>(0.0));
    let a = clamp(center_raw.a, 0.0, 1.0);
    textureStore(sb_dst_tex, coord, vec4<f32>(clamp(out_rgb, vec3<f32>(0.0), vec3<f32>(1.0)) * a, a));
}
"#;

const SHARPEN_COMBINE_WGSL: &str = r#"
struct SharpenCombineParams {
    width: u32,
    height: u32,
    mode: u32,
    _pad0: u32,
    param0: f32,
    param1: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0) var sh_orig_tex: texture_2d<f32>;
@group(0) @binding(1) var sh_blur_tex: texture_2d<f32>;
@group(0) @binding(2) var sh_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(3) var<uniform> sh_params: SharpenCombineParams;

@compute @workgroup_size(8, 8, 1)
fn cs_sharpen_combine(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= sh_params.width || gid.y >= sh_params.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    let orig_raw = textureLoad(sh_orig_tex, coord, 0);
    let a = clamp(orig_raw.a, 0.0, 1.0);
    if a <= 0.0 {
        textureStore(sh_dst_tex, coord, vec4<f32>(0.0));
        return;
    }
    let o = clamp(orig_raw.rgb / a, vec3<f32>(0.0), vec3<f32>(1.0));
    let blur_raw = textureLoad(sh_blur_tex, coord, 0);
    var b = vec3<f32>(0.0);
    if blur_raw.a > 0.0 {
        b = clamp(blur_raw.rgb / blur_raw.a, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    let d = o - b;
    var out_rgb: vec3<f32>;
    switch sh_params.mode {
        case 1u: {
            // HighPass
            out_rgb = vec3<f32>(0.5) + d;
        }
        case 2u: {
            // SmartSharpen
            let k = sh_params.param0;
            let nr = sh_params.param1;
            let keep = vec3<f32>(1.0) - nr * exp(-abs(d) * 40.0);
            out_rgb = o + k * d * keep;
        }
        default: {
            // UnsharpMask
            let k = sh_params.param0;
            let t = sh_params.param1;
            let mask = abs(d) + vec3<f32>(1e-6) >= vec3<f32>(t);
            out_rgb = select(o, o + k * d, mask);
        }
    }
    let clamped = clamp(out_rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    textureStore(sh_dst_tex, coord, vec4<f32>(clamped * a, a));
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DistortUniforms {
    width: u32,
    height: u32,
    mode: u32,
    _pad0: u32,
    param0: f32,
    param1: f32,
    _pad1: f32,
    _pad2: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GaussianUniforms {
    width: u32,
    height: u32,
    radius: u32,
    vertical: u32,
    sigma: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SurfaceBlurUniforms {
    width: u32,
    height: u32,
    radius: u32,
    _pad0: u32,
    threshold: f32,
    _pad1: f32,
    _pad2: f32,
    _pad3: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SharpenCombineUniforms {
    width: u32,
    height: u32,
    mode: u32,
    _pad0: u32,
    param0: f32,
    param1: f32,
    _pad1: f32,
    _pad2: f32,
}

pub(crate) struct PhotoFxPipelines {
    pub(crate) distort_pipeline: wgpu::ComputePipeline,
    pub(crate) gaussian_blur_pipeline: wgpu::ComputePipeline,
    pub(crate) surface_blur_pipeline: wgpu::ComputePipeline,
    pub(crate) sharpen_combine_pipeline: wgpu::ComputePipeline,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ApplyMaskUniforms {
    width: u32,
    height: u32,
    mode: u32,
    _pad0: u32,
}

pub(crate) struct ApplyMaskPipelines {
    pub(crate) bind_group_layout: wgpu::BindGroupLayout,
    pub(crate) pipeline: wgpu::ComputePipeline,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ResampleUniforms {
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
    mode: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

pub(crate) struct BasicComputePipelines {
    pub(crate) box_blur_pipeline: wgpu::ComputePipeline,
    pub(crate) color_matrix_pipeline: wgpu::ComputePipeline,
}

const MAX_CACHED_LUT_TABLES: usize = 4;

struct CachedLutTable {
    size: usize,
    hash: u64,
    data: Vec<[f32; 3]>,
    buffer: Arc<wgpu::Buffer>,
}

fn hash_lut_data(data: &[[f32; 3]]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for entry in data {
        for &v in entry {
            for b in v.to_bits().to_le_bytes() {
                hash ^= u64::from(b);
                hash = hash.wrapping_mul(0x100000001b3);
            }
        }
    }
    hash
}

pub(crate) struct Lut3dPipelines {
    pub(crate) bind_group_layout: wgpu::BindGroupLayout,
    pub(crate) pipeline: wgpu::ComputePipeline,
    table_cache: Mutex<Vec<CachedLutTable>>,
}

impl Lut3dPipelines {
    /// Return a cached GPU storage buffer for `lut`, allocating and uploading
    /// only on cache miss (saves 78 KiB–4.4 MiB per frame for repeated LUTs).
    pub(crate) fn table_buffer(
        &self,
        device: &wgpu::Device,
        lut: &crate::render_ir::Lut3dKernelParams,
    ) -> Arc<wgpu::Buffer> {
        let hash = hash_lut_data(&lut.data);
        if let Ok(mut cache) = self.table_cache.lock() {
            if let Some(pos) = cache
                .iter()
                .position(|e| e.size == lut.size && e.hash == hash && e.data == lut.data)
            {
                let entry = cache.remove(pos);
                let buffer = Arc::clone(&entry.buffer);
                cache.insert(0, entry);
                return buffer;
            }
        }
        let table: Vec<[f32; 4]> = lut.data.iter().map(|c| [c[0], c[1], c[2], 0.0]).collect();
        let buffer = Arc::new(
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_lut3d_table"),
                contents: bytemuck_cast(&table),
                usage: wgpu::BufferUsages::STORAGE,
            }),
        );
        if let Ok(mut cache) = self.table_cache.lock() {
            if cache.len() >= MAX_CACHED_LUT_TABLES {
                cache.pop();
            }
            cache.insert(
                0,
                CachedLutTable {
                    size: lut.size,
                    hash,
                    data: lut.data.clone(),
                    buffer: Arc::clone(&buffer),
                },
            );
        }
        buffer
    }
}

/// Compute shader pipelines compiled lazily on first use so `WgpuBackend::new()`
/// does not pay for WGSL parsing and PSO creation of unused kernels.
pub(crate) struct GpuComputePipelines {
    bind_group_layout: OnceLock<wgpu::BindGroupLayout>,
    pipeline_layout: OnceLock<wgpu::PipelineLayout>,
    basic: OnceLock<BasicComputePipelines>,
    lut3d: OnceLock<Lut3dPipelines>,
    color: OnceLock<super::color::ColorPipelines>,
    resample_pipeline: OnceLock<wgpu::ComputePipeline>,
    apply_mask: OnceLock<ApplyMaskPipelines>,
    extra_fx: OnceLock<ExtraFxPipelines>,
    photo_fx: OnceLock<PhotoFxPipelines>,
    vfx: OnceLock<super::vfx_compute::VfxComputePipelines>,
    noise: OnceLock<super::noise::GpuNoisePipeline>,
}

impl GpuComputePipelines {
    pub(crate) fn new() -> Self {
        Self {
            bind_group_layout: OnceLock::new(),
            pipeline_layout: OnceLock::new(),
            basic: OnceLock::new(),
            lut3d: OnceLock::new(),
            color: OnceLock::new(),
            resample_pipeline: OnceLock::new(),
            apply_mask: OnceLock::new(),
            extra_fx: OnceLock::new(),
            photo_fx: OnceLock::new(),
            vfx: OnceLock::new(),
            noise: OnceLock::new(),
        }
    }

    pub(crate) fn bind_group_layout(&self, device: &wgpu::Device) -> &wgpu::BindGroupLayout {
        self.bind_group_layout.get_or_init(|| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("compute_bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Texture {
                            multisampled: false,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::StorageTexture {
                            access: wgpu::StorageTextureAccess::WriteOnly,
                            format: RENDER_FORMAT,
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            })
        })
    }

    fn pipeline_layout(&self, device: &wgpu::Device) -> &wgpu::PipelineLayout {
        self.pipeline_layout.get_or_init(|| {
            let bgl = self.bind_group_layout(device);
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("compute_pipeline_layout"),
                bind_group_layouts: &[bgl],
                push_constant_ranges: &[],
            })
        })
    }

    pub(crate) fn basic(
        &self,
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
    ) -> &BasicComputePipelines {
        self.basic.get_or_init(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("rust_motion_compute_shader"),
                source: wgpu::ShaderSource::Wgsl(COMPUTE_WGSL.into()),
            });
            let pipeline_layout = self.pipeline_layout(device);
            let box_blur_pipeline =
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("compute_box_blur_pipeline"),
                    layout: Some(pipeline_layout),
                    module: &shader,
                    entry_point: "cs_box_blur",
                    compilation_options: Default::default(),
                    cache,
                });
            let color_matrix_pipeline =
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("compute_color_matrix_pipeline"),
                    layout: Some(pipeline_layout),
                    module: &shader,
                    entry_point: "cs_color_matrix",
                    compilation_options: Default::default(),
                    cache,
                });
            BasicComputePipelines {
                box_blur_pipeline,
                color_matrix_pipeline,
            }
        })
    }

    pub(crate) fn color(
        &self,
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
    ) -> &super::color::ColorPipelines {
        self.color
            .get_or_init(|| super::color::ColorPipelines::new(device, cache))
    }

    pub(crate) fn lut3d(
        &self,
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
    ) -> &Lut3dPipelines {
        self.lut3d.get_or_init(|| {
            let lut3d_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("rust_motion_lut3d_shader"),
                source: wgpu::ShaderSource::Wgsl(LUT3D_WGSL.into()),
            });
            let bind_group_layout =
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("compute_lut3d_bgl"),
                    entries: &[
                        wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::Texture {
                                multisampled: false,
                                view_dimension: wgpu::TextureViewDimension::D2,
                                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::StorageTexture {
                                access: wgpu::StorageTextureAccess::WriteOnly,
                                format: RENDER_FORMAT,
                                view_dimension: wgpu::TextureViewDimension::D2,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 2,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 3,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Storage { read_only: true },
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                    ],
                });
            let lut3d_pipeline_layout =
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("compute_lut3d_pipeline_layout"),
                    bind_group_layouts: &[&bind_group_layout],
                    push_constant_ranges: &[],
                });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("compute_lut3d_pipeline"),
                layout: Some(&lut3d_pipeline_layout),
                module: &lut3d_shader,
                entry_point: "cs_lut_3d",
                compilation_options: Default::default(),
                cache,
            });
            Lut3dPipelines {
                bind_group_layout,
                pipeline,
                table_cache: Mutex::new(Vec::new()),
            }
        })
    }

    pub(crate) fn resample(
        &self,
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
    ) -> &wgpu::ComputePipeline {
        self.resample_pipeline.get_or_init(|| {
            let resample_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("rust_motion_resample_shader"),
                source: wgpu::ShaderSource::Wgsl(RESAMPLE_WGSL.into()),
            });
            let pipeline_layout = self.pipeline_layout(device);
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("compute_resample_pipeline"),
                layout: Some(pipeline_layout),
                module: &resample_shader,
                entry_point: "cs_resample",
                compilation_options: Default::default(),
                cache,
            })
        })
    }

    pub(crate) fn apply_mask(
        &self,
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
    ) -> &ApplyMaskPipelines {
        self.apply_mask.get_or_init(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("rust_motion_apply_mask_shader"),
                source: wgpu::ShaderSource::Wgsl(APPLY_MASK_WGSL.into()),
            });
            let bind_group_layout =
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("compute_apply_mask_bgl"),
                    entries: &[
                        wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::Texture {
                                multisampled: false,
                                view_dimension: wgpu::TextureViewDimension::D2,
                                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::Texture {
                                multisampled: false,
                                view_dimension: wgpu::TextureViewDimension::D2,
                                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 2,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::StorageTexture {
                                access: wgpu::StorageTextureAccess::WriteOnly,
                                format: RENDER_FORMAT,
                                view_dimension: wgpu::TextureViewDimension::D2,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 3,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        },
                    ],
                });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("compute_apply_mask_pipeline_layout"),
                bind_group_layouts: &[&bind_group_layout],
                push_constant_ranges: &[],
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("compute_apply_mask_pipeline"),
                layout: Some(&layout),
                module: &shader,
                entry_point: "cs_apply_mask",
                compilation_options: Default::default(),
                cache,
            });
            ApplyMaskPipelines {
                bind_group_layout,
                pipeline,
            }
        })
    }

    pub(crate) fn extra_fx(
        &self,
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
    ) -> &ExtraFxPipelines {
        self.extra_fx.get_or_init(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("rust_motion_extra_fx_shader"),
                source: wgpu::ShaderSource::Wgsl(EXTRA_FX_WGSL.into()),
            });
            let pipeline_layout = self.pipeline_layout(device);
            let shadow_tint_pipeline =
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("compute_shadow_tint_pipeline"),
                    layout: Some(pipeline_layout),
                    module: &shader,
                    entry_point: "cs_shadow_tint",
                    compilation_options: Default::default(),
                    cache,
                });
            let chromatic_aberration_pipeline =
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("compute_chromatic_aberration_pipeline"),
                    layout: Some(pipeline_layout),
                    module: &shader,
                    entry_point: "cs_chromatic_aberration",
                    compilation_options: Default::default(),
                    cache,
                });
            ExtraFxPipelines {
                shadow_tint_pipeline,
                chromatic_aberration_pipeline,
            }
        })
    }

    pub(crate) fn photo_fx(
        &self,
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
    ) -> &PhotoFxPipelines {
        self.photo_fx.get_or_init(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("rust_motion_photo_fx_shader"),
                source: wgpu::ShaderSource::Wgsl(PHOTO_FX_WGSL.into()),
            });
            let pipeline_layout = self.pipeline_layout(device);
            let distort_pipeline =
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("compute_distort_pipeline"),
                    layout: Some(pipeline_layout),
                    module: &shader,
                    entry_point: "cs_distort",
                    compilation_options: Default::default(),
                    cache,
                });
            let gaussian_blur_pipeline =
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("compute_gaussian_blur_pipeline"),
                    layout: Some(pipeline_layout),
                    module: &shader,
                    entry_point: "cs_gaussian_blur",
                    compilation_options: Default::default(),
                    cache,
                });
            let surface_blur_pipeline =
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("compute_surface_blur_pipeline"),
                    layout: Some(pipeline_layout),
                    module: &shader,
                    entry_point: "cs_surface_blur",
                    compilation_options: Default::default(),
                    cache,
                });

            // Reuse apply_mask's 4-binding layout (2 input textures + 1 output + 1 uniform).
            let am = self.apply_mask(device, cache);
            let sh_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("rust_motion_sharpen_combine_shader"),
                source: wgpu::ShaderSource::Wgsl(SHARPEN_COMBINE_WGSL.into()),
            });
            let sh_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("compute_sharpen_combine_pipeline_layout"),
                bind_group_layouts: &[&am.bind_group_layout],
                push_constant_ranges: &[],
            });
            let sharpen_combine_pipeline =
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("compute_sharpen_combine_pipeline"),
                    layout: Some(&sh_layout),
                    module: &sh_shader,
                    entry_point: "cs_sharpen_combine",
                    compilation_options: Default::default(),
                    cache,
                });
            PhotoFxPipelines {
                distort_pipeline,
                gaussian_blur_pipeline,
                surface_blur_pipeline,
                sharpen_combine_pipeline,
            }
        })
    }

    pub(crate) fn vfx(
        &self,
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
    ) -> &super::vfx_compute::VfxComputePipelines {
        self.vfx.get_or_init(|| {
            let basic_layout = self.pipeline_layout(device);
            let dual_bgl = &self.apply_mask(device, cache).bind_group_layout;
            let storage_bgl = &self.lut3d(device, cache).bind_group_layout;
            super::vfx_compute::VfxComputePipelines::new(
                device,
                cache,
                basic_layout,
                dual_bgl,
                storage_bgl,
            )
        })
    }

    pub(crate) fn noise(
        &self,
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
    ) -> &super::noise::GpuNoisePipeline {
        self.noise
            .get_or_init(|| super::noise::GpuNoisePipeline::new(device, cache))
    }
}

impl WgpuBackend {
    pub(crate) fn create_compute_texture(
        &self,
        width: u32,
        height: u32,
        label: &str,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: RENDER_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        (texture, view)
    }

    /// A color texture for the general multi-pass path: a pooled one when
    /// available, or a new one. With `clear_into`, a pooled texture is cleared
    /// to transparent, recorded there for the caller to submit before the
    /// pass that first uses it; callers skip that when the first pass writes
    /// every pixel anyway.
    pub(crate) fn acquire_dag_texture(
        &self,
        width: u32,
        height: u32,
        label: &str,
        clear_into: Option<&mut wgpu::CommandEncoder>,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let pooled = self
            .dag_textures
            .lock()
            .ok()
            .and_then(|mut pool| pool.pop(width, height));
        let Some((texture, view)) = pooled else {
            return self.create_compute_texture(width, height, label);
        };
        // New textures are zero-initialized by wgpu; a reused one holds the
        // last frame's pixels, which a partial write would leave visible.
        let Some(clears) = clear_into else {
            return (texture, view);
        };
        let _clear = clears.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("dag_texture_clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        (texture, view)
    }

    /// Return a texture from [`WgpuBackend::acquire_dag_texture`] to the pool.
    /// Work already submitted that uses it still runs first: the queue
    /// executes in submission order, so a later frame's writes wait for it.
    pub(crate) fn release_dag_texture(
        &self,
        width: u32,
        height: u32,
        texture: wgpu::Texture,
        view: wgpu::TextureView,
    ) {
        if let Ok(mut pool) = self.dag_textures.lock() {
            pool.push(width, height, texture, view);
        }
    }

    pub(crate) fn upload_rgba_texture(
        &self,
        width: u32,
        height: u32,
        rgba: &[u8],
        label: &str,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let (texture, view) = self.create_compute_texture(width, height, label);
        self.ctx.queue.write_texture(
            texture.as_image_copy(),
            rgba,
            wgpu::ImageDataLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        (texture, view)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_box_blur_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        radius: u32,
        vertical: bool,
        edge_repeat: bool,
    ) {
        let params = BlurUniforms {
            width,
            height,
            radius,
            axis: (if vertical { 1 } else { 0 }) | (if edge_repeat { 2 } else { 0 }),
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_blur_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_blur_bg"),
                layout: self.ctx.compute.bind_group_layout(&self.ctx.device),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(dst_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: uniform_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(if vertical {
                "compute_box_blur_v"
            } else {
                "compute_box_blur_h"
            }),
            timestamp_writes: None,
        });
        pass.set_pipeline(
            &self
                .ctx
                .compute
                .basic(&self.ctx.device, self.ctx.pipeline_cache())
                .box_blur_pipeline,
        );
        pass.set_bind_group(0, &bg, &[]);
        // One invocation per BLUR_SEGMENT pixels along the axis, per line.
        let (x_invocations, y_invocations) = if vertical {
            (width, height.div_ceil(BLUR_SEGMENT))
        } else {
            (width.div_ceil(BLUR_SEGMENT), height)
        };
        pass.dispatch_workgroups(x_invocations.div_ceil(8), y_invocations.div_ceil(8), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_apply_mask_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        mask_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        mode: u32,
    ) {
        let pipelines = self
            .ctx
            .compute
            .apply_mask(&self.ctx.device, self.ctx.pipeline_cache());
        let params = ApplyMaskUniforms {
            width,
            height,
            mode,
            _pad0: 0,
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_apply_mask_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_apply_mask_bg"),
                layout: &pipelines.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(mask_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(dst_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: uniform_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("compute_apply_mask"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pipelines.pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_shadow_tint_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        color: [f32; 4],
    ) {
        let params = ShadowTintUniforms {
            width,
            height,
            _pad0: 0,
            _pad1: 0,
            color,
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_shadow_tint_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_shadow_tint_bg"),
                layout: self.ctx.compute.bind_group_layout(&self.ctx.device),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(dst_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: uniform_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("compute_shadow_tint"),
            timestamp_writes: None,
        });
        pass.set_pipeline(
            &self
                .ctx
                .compute
                .extra_fx(&self.ctx.device, self.ctx.pipeline_cache())
                .shadow_tint_pipeline,
        );
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_chromatic_aberration_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        dx: f32,
        dy: f32,
    ) {
        let params = ChromaticAberrationUniforms {
            width,
            height,
            dx,
            dy,
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_chromatic_aberration_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_chromatic_aberration_bg"),
                layout: self.ctx.compute.bind_group_layout(&self.ctx.device),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(dst_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: uniform_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("compute_chromatic_aberration"),
            timestamp_writes: None,
        });
        pass.set_pipeline(
            &self
                .ctx
                .compute
                .extra_fx(&self.ctx.device, self.ctx.pipeline_cache())
                .chromatic_aberration_pipeline,
        );
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_distort_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        mode: u32,
        param0: f32,
        param1: f32,
    ) {
        let params = DistortUniforms {
            width,
            height,
            mode,
            _pad0: 0,
            param0,
            param1,
            _pad1: 0.0,
            _pad2: 0.0,
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_distort_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_distort_bg"),
                layout: self.ctx.compute.bind_group_layout(&self.ctx.device),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(dst_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: uniform_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("compute_distort"),
            timestamp_writes: None,
        });
        pass.set_pipeline(
            &self
                .ctx
                .compute
                .photo_fx(&self.ctx.device, self.ctx.pipeline_cache())
                .distort_pipeline,
        );
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_gaussian_blur_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        sigma: f32,
        vertical: bool,
    ) {
        let radius = if sigma < 0.05 {
            0
        } else {
            (sigma * 3.0).ceil().clamp(0.0, 128.0) as u32
        };
        let params = GaussianUniforms {
            width,
            height,
            radius,
            vertical: u32::from(vertical),
            sigma,
            _pad0: 0.0,
            _pad1: 0.0,
            _pad2: 0.0,
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_gaussian_blur_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_gaussian_blur_bg"),
                layout: self.ctx.compute.bind_group_layout(&self.ctx.device),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(dst_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: uniform_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(if vertical {
                "compute_gaussian_blur_v"
            } else {
                "compute_gaussian_blur_h"
            }),
            timestamp_writes: None,
        });
        pass.set_pipeline(
            &self
                .ctx
                .compute
                .photo_fx(&self.ctx.device, self.ctx.pipeline_cache())
                .gaussian_blur_pipeline,
        );
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_surface_blur_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        radius: u32,
        threshold: f32,
    ) {
        let params = SurfaceBlurUniforms {
            width,
            height,
            radius,
            _pad0: 0,
            threshold,
            _pad1: 0.0,
            _pad2: 0.0,
            _pad3: 0.0,
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_surface_blur_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_surface_blur_bg"),
                layout: self.ctx.compute.bind_group_layout(&self.ctx.device),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(dst_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: uniform_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("compute_surface_blur"),
            timestamp_writes: None,
        });
        pass.set_pipeline(
            &self
                .ctx
                .compute
                .photo_fx(&self.ctx.device, self.ctx.pipeline_cache())
                .surface_blur_pipeline,
        );
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_sharpen_combine_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        orig_view: &wgpu::TextureView,
        blur_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        mode: u32,
        param0: f32,
        param1: f32,
    ) {
        let am = self
            .ctx
            .compute
            .apply_mask(&self.ctx.device, self.ctx.pipeline_cache());
        let pfx = self
            .ctx
            .compute
            .photo_fx(&self.ctx.device, self.ctx.pipeline_cache());
        let params = SharpenCombineUniforms {
            width,
            height,
            mode,
            _pad0: 0,
            param0,
            param1,
            _pad1: 0.0,
            _pad2: 0.0,
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_sharpen_combine_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_sharpen_combine_bg"),
                layout: &am.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(orig_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(blur_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(dst_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: uniform_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("compute_sharpen_combine"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pfx.sharpen_combine_pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    pub(crate) fn encode_color_matrix_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        matrix: &[f32; 12],
    ) {
        let params = ColorMatrixUniforms {
            width,
            height,
            _pad0: 0,
            _pad1: 0,
            row0: [matrix[0], matrix[1], matrix[2], matrix[3]],
            row1: [matrix[4], matrix[5], matrix[6], matrix[7]],
            row2: [matrix[8], matrix[9], matrix[10], matrix[11]],
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_color_matrix_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_color_matrix_bg"),
                layout: self.ctx.compute.bind_group_layout(&self.ctx.device),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(dst_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: uniform_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("compute_color_matrix"),
            timestamp_writes: None,
        });
        pass.set_pipeline(
            &self
                .ctx
                .compute
                .basic(&self.ctx.device, self.ctx.pipeline_cache())
                .color_matrix_pipeline,
        );
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_lut3d_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        lut: &crate::render_ir::Lut3dKernelParams,
    ) {
        let params = Lut3dUniforms {
            width,
            height,
            lut_size: lut.size as u32,
            tetrahedral: u32::from(lut.tetrahedral),
            domain_min: [lut.domain_min[0], lut.domain_min[1], lut.domain_min[2], 0.0],
            domain_max: [lut.domain_max[0], lut.domain_max[1], lut.domain_max[2], 0.0],
            amount: lut.amount,
            _pad0: 0.0,
            _pad1: 0.0,
            _pad2: 0.0,
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_lut3d_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let lut3d = self
            .ctx
            .compute
            .lut3d(&self.ctx.device, self.ctx.pipeline_cache());
        let table_buf = lut3d.table_buffer(&self.ctx.device, lut);
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_lut3d_bg"),
                layout: &lut3d.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(dst_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: uniform_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: table_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("compute_lut_3d"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&lut3d.pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_resample_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        src_width: u32,
        src_height: u32,
        dst_width: u32,
        dst_height: u32,
        bicubic: bool,
    ) {
        let params = ResampleUniforms {
            src_width,
            src_height,
            dst_width,
            dst_height,
            mode: u32::from(bicubic),
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_resample_uniforms"),
                contents: bytemuck_cast(&[params]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_resample_bg"),
                layout: self.ctx.compute.bind_group_layout(&self.ctx.device),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(dst_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: uniform_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("compute_resample"),
            timestamp_writes: None,
        });
        pass.set_pipeline(
            self.ctx
                .compute
                .resample(&self.ctx.device, self.ctx.pipeline_cache()),
        );
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(dst_width.div_ceil(8), dst_height.div_ceil(8), 1);
    }

    /// Copy `texture` to host memory, waiting for the queue to finish. Returns
    /// the image with the time spent waiting for the GPU and the time spent
    /// copying the mapped rows out.
    pub(crate) fn readback_texture(
        &self,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Result<(image::RgbaImage, ReadbackTiming), RasterError> {
        let bytes_per_row = align_to_256(width * 4);
        let size = u64::from(bytes_per_row) * u64::from(height);
        // Readbacks block until mapped and unmap before returning, so one
        // buffer of the right size can serve every call. Take it out of the
        // cache while in use so a concurrent caller allocates its own.
        let staging = match self.readback_staging.lock().ok().and_then(|mut c| c.take()) {
            Some((cached_size, buffer)) if cached_size == size => buffer,
            _ => self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("compute_readback_buffer"),
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
        };
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("compute_readback_encoder"),
            });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::ImageCopyBuffer {
                buffer: &staging,
                layout: wgpu::ImageDataLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.ctx.queue.submit(Some(encoder.finish()));
        let (tx, rx) = std::sync::mpsc::channel();
        staging.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let wait_start = std::time::Instant::now();
        self.ctx.device.poll(wgpu::Maintain::Wait);
        rx.recv()
            .map_err(|e| RasterError::Scene(format!("readback channel failed: {e}")))?
            .map_err(|e| RasterError::Scene(format!("readback map failed: {e}")))?;
        let wait_ns = wait_start.elapsed().as_nanos() as u64;
        let copy_start = std::time::Instant::now();
        let mapped = staging.slice(..).get_mapped_range();
        let row_bytes = (width * 4) as usize;
        let total_bytes = row_bytes * height as usize;
        let pixels = if bytes_per_row as usize == row_bytes {
            mapped[..total_bytes].to_vec()
        } else {
            let mut pixels = Vec::with_capacity(total_bytes);
            for row in 0..height {
                let start = (row * bytes_per_row) as usize;
                pixels.extend_from_slice(&mapped[start..start + row_bytes]);
            }
            pixels
        };
        drop(mapped);
        staging.unmap();
        if let Ok(mut cache) = self.readback_staging.lock() {
            *cache = Some((size, staging));
        }
        let timing = ReadbackTiming {
            wait_ns,
            copy_ns: copy_start.elapsed().as_nanos() as u64,
        };
        image::RgbaImage::from_raw(width, height, pixels)
            .map(|image| (image, timing))
            .ok_or_else(|| RasterError::ImageEncode("invalid texture readback".into()))
    }
}

/// Host-side timing of one blocking texture readback.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ReadbackTiming {
    /// Waiting for the queue to finish all work submitted before the copy.
    pub(crate) wait_ns: u64,
    /// Copying the mapped rows into the output image.
    pub(crate) copy_ns: u64,
}
