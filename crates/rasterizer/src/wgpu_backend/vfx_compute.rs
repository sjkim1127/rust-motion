//! GPU compute pipelines for advanced VFX and optical filters:
//! radial blur, directional/camera motion blur, Brown-Conrady lens correction,
//! displacement map, optical glow pyramid, and film emulation (grain + halation).

use super::*;
use wgpu::util::DeviceExt;

pub(super) const VFX_BASIC_WGSL: &str = r#"
struct RadialBlurParams {
    width: u32,
    height: u32,
    method: u32,
    max_samples: u32,
    amount: f32,
    center_x: f32,
    center_y: f32,
    _pad0: f32,
};

@group(0) @binding(0) var rb_src_tex: texture_2d<f32>;
@group(0) @binding(1) var rb_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> rb_params: RadialBlurParams;

fn rb_load_straight(x: i32, y: i32, w: i32, h: i32) -> vec4<f32> {
    if x < 0 || y < 0 || x >= w || y >= h {
        return vec4<f32>(0.0);
    }
    let px = textureLoad(rb_src_tex, vec2<i32>(x, y), 0);
    if px.a <= 0.0 {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(clamp(px.rgb / px.a, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(px.a, 0.0, 1.0));
}

fn rb_sample_premul(sx: f32, sy: f32, w: i32, h: i32) -> vec4<f32> {
    let fx0 = sx - 0.5;
    let fy0 = sy - 0.5;
    let x0 = i32(floor(fx0));
    let y0 = i32(floor(fy0));
    let tx = fx0 - floor(fx0);
    let ty = fy0 - floor(fy0);
    let p00 = rb_load_straight(x0, y0, w, h);
    let p10 = rb_load_straight(x0 + 1, y0, w, h);
    let p01 = rb_load_straight(x0, y0 + 1, w, h);
    let p11 = rb_load_straight(x0 + 1, y0 + 1, w, h);
    let w00 = (1.0 - tx) * (1.0 - ty);
    let w10 = tx * (1.0 - ty);
    let w01 = (1.0 - tx) * ty;
    let w11 = tx * ty;
    let a = p00.a * w00 + p10.a * w10 + p01.a * w01 + p11.a * w11;
    let rgb_s = p00.rgb * (p00.a * w00) + p10.rgb * (p10.a * w10) + p01.rgb * (p01.a * w01) + p11.rgb * (p11.a * w11);
    return vec4<f32>(rgb_s, a);
}

@compute @workgroup_size(8, 8, 1)
fn cs_radial_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= rb_params.width || gid.y >= rb_params.height {
        return;
    }
    let w = i32(rb_params.width);
    let h = i32(rb_params.height);
    let cx = f32(rb_params.width) * rb_params.center_x;
    let cy = f32(rb_params.height) * rb_params.center_y;
    let x = f32(gid.x) + 0.5;
    let y = f32(gid.y) + 0.5;
    let dx = x - cx;
    let dy = y - cy;
    let r = sqrt(dx * dx + dy * dy);
    let amount = clamp(rb_params.amount, 0.0, 100.0);
    let max_n = f32(max(rb_params.max_samples, 1u));

    var acc = vec4<f32>(0.0);
    var count = 1u;
    if rb_params.method != 0u {
        let arc = radians(amount);
        let n = u32(clamp(ceil(arc * r), 1.0, max_n));
        count = n + 1u;
        for (var i = 0u; i <= n; i = i + 1u) {
            let t = (f32(i) / f32(n) - 0.5) * arc;
            let s = sin(t);
            let c = cos(t);
            acc = acc + rb_sample_premul(cx + dx * c - dy * s, cy + dx * s + dy * c, w, h);
        }
    } else {
        let span = amount / 200.0;
        let n = u32(clamp(ceil(span * r), 1.0, max_n));
        count = n + 1u;
        for (var i = 0u; i <= n; i = i + 1u) {
            let k = 1.0 - span * f32(i) / f32(n);
            acc = acc + rb_sample_premul(cx + dx * k, cy + dy * k, w, h);
        }
    }
    let avg = acc / f32(count);
    let a = clamp(avg.a, 0.0, 1.0);
    let rgb = clamp(avg.rgb, vec3<f32>(0.0), vec3<f32>(a));
    textureStore(rb_dst_tex, vec2<i32>(gid.xy), vec4<f32>(rgb, a));
}

struct MotionBlurParams {
    width: u32,
    height: u32,
    samples: u32,
    kernel_kind: u32,
    dx_total: f32,
    dy_total: f32,
    _pad0: f32,
    _pad1: f32,
};

@group(0) @binding(0) var mb_src_tex: texture_2d<f32>;
@group(0) @binding(1) var mb_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> mb_params: MotionBlurParams;

fn rust_round(v: f32) -> f32 {
    if v >= 0.0 {
        return floor(v + 0.5);
    }
    return ceil(v - 0.5);
}

fn mb_weight(centered: f32, kind: u32) -> f32 {
    if kind == 1u {
        return max(1.0 - abs(centered), 0.001);
    }
    if kind == 2u {
        let z = centered / 0.5;
        return exp(-0.5 * z * z);
    }
    return 1.0;
}

@compute @workgroup_size(8, 8, 1)
fn cs_motion_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= mb_params.width || gid.y >= mb_params.height {
        return;
    }
    let w = i32(mb_params.width);
    let h = i32(mb_params.height);
    let n = clamp(mb_params.samples, 3u, 64u);
    let denom = f32(n - 1u);
    var wsum = 0.0;
    for (var i = 0u; i < n; i = i + 1u) {
        let u = f32(i) / denom;
        let centered = (u - 0.5) * 2.0;
        wsum = wsum + mb_weight(centered, mb_params.kernel_kind);
    }
    let inv_wsum = 1.0 / max(wsum, 1e-6);
    var acc = vec4<f32>(0.0);
    let fx = f32(gid.x);
    let fy = f32(gid.y);
    for (var i = 0u; i < n; i = i + 1u) {
        let u01 = f32(i) / denom;
        let u = u01 - 0.5;
        let sx = clamp(i32(rust_round(fx + u * mb_params.dx_total)), 0, w - 1);
        let sy = clamp(i32(rust_round(fy + u * mb_params.dy_total)), 0, h - 1);
        let px = textureLoad(mb_src_tex, vec2<i32>(sx, sy), 0);
        let wt = mb_weight((u01 - 0.5) * 2.0, mb_params.kernel_kind) * inv_wsum;
        acc = acc + px * wt;
    }
    let out_px = clamp(acc, vec4<f32>(0.0), vec4<f32>(1.0));
    textureStore(mb_dst_tex, vec2<i32>(gid.xy), out_px);
}

struct LensCorrectionParams {
    width: u32,
    height: u32,
    has_vignette: u32,
    _pad0: u32,
    center_scale: vec4<f32>, // cx, cy, inv_scale, scale
    radial_k: vec4<f32>,     // k1, k2, k3, cos4_strength
    tang_tca: vec4<f32>,     // p1, p2, kr_scale, kb_scale
    vig_poly: vec4<f32>,     // v1, v2, v3, _pad
};

@group(0) @binding(0) var lc_src_tex: texture_2d<f32>;
@group(0) @binding(1) var lc_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> lc_params: LensCorrectionParams;

fn lc_clamp_px(x: i32, y: i32, w: i32, h: i32) -> vec4<f32> {
    let cx = clamp(x, 0, w - 1);
    let cy = clamp(y, 0, h - 1);
    let px = textureLoad(lc_src_tex, vec2<i32>(cx, cy), 0);
    if px.a <= 0.0 {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(px.rgb / px.a, px.a);
}

fn lc_sample_ch(sx: f32, sy: f32, w: i32, h: i32, ch: u32) -> f32 {
    let x0 = i32(floor(sx));
    let y0 = i32(floor(sy));
    let fx = sx - f32(x0);
    let fy = sy - f32(y0);
    let p00 = lc_clamp_px(x0, y0, w, h)[ch];
    let p10 = lc_clamp_px(x0 + 1, y0, w, h)[ch];
    let p01 = lc_clamp_px(x0, y0 + 1, w, h)[ch];
    let p11 = lc_clamp_px(x0 + 1, y0 + 1, w, h)[ch];
    let top = p00 + (p10 - p00) * fx;
    let bot = p01 + (p11 - p01) * fx;
    return top + (bot - top) * fy;
}

@compute @workgroup_size(8, 8, 1)
fn cs_lens_correction(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= lc_params.width || gid.y >= lc_params.height {
        return;
    }
    let w = i32(lc_params.width);
    let h = i32(lc_params.height);
    let cx = lc_params.center_scale.x;
    let cy = lc_params.center_scale.y;
    let inv_scale = lc_params.center_scale.z;
    let scale = lc_params.center_scale.w;
    let xn = (f32(gid.x) - cx) * inv_scale;
    let yn = (f32(gid.y) - cy) * inv_scale;
    let r2 = xn * xn + yn * yn;
    let k1 = lc_params.radial_k.x;
    let k2 = lc_params.radial_k.y;
    let k3 = lc_params.radial_k.z;
    let cos4 = lc_params.radial_k.w;
    let p1 = lc_params.tang_tca.x;
    let p2 = lc_params.tang_tca.y;
    let kr_scale = lc_params.tang_tca.z;
    let kb_scale = lc_params.tang_tca.w;
    let radial = 1.0 + r2 * (k1 + r2 * (k2 + r2 * k3));
    let tx = 2.0 * p1 * xn * yn + p2 * (r2 + 2.0 * xn * xn);
    let ty = p1 * (r2 + 2.0 * yn * yn) + 2.0 * p2 * xn * yn;
    let xd = xn * radial + tx;
    let yd = yn * radial + ty;
    let sx_g = cx + xd * scale;
    let sy_g = cy + yd * scale;
    let sx_r = cx + xd * kr_scale * scale;
    let sy_r = cy + yd * kr_scale * scale;
    let sx_b = cx + xd * kb_scale * scale;
    let sy_b = cy + yd * kb_scale * scale;
    var r = lc_sample_ch(sx_r, sy_r, w, h, 0u);
    var g = lc_sample_ch(sx_g, sy_g, w, h, 1u);
    var b = lc_sample_ch(sx_b, sy_b, w, h, 2u);
    let a = lc_sample_ch(sx_g, sy_g, w, h, 3u);
    if lc_params.has_vignette != 0u {
        let v1 = lc_params.vig_poly.x;
        let v2 = lc_params.vig_poly.y;
        let v3 = lc_params.vig_poly.z;
        let poly_gain = max(1.0 + r2 * (v1 + r2 * (v2 + r2 * v3)), 0.0);
        let c = 1.0 + r2 * 0.35;
        let cos4_gain = 1.0 + cos4 * (c * c - 1.0);
        let vig = poly_gain * cos4_gain;
        r = r * vig;
        g = g * vig;
        b = b * vig;
    }
    let a_q = floor(clamp(a, 0.0, 1.0) * 255.0 + 0.5) / 255.0;
    let rgb = clamp(vec3<f32>(r, g, b), vec3<f32>(0.0), vec3<f32>(1.0)) * a_q;
    textureStore(lc_dst_tex, vec2<i32>(gid.xy), vec4<f32>(rgb, a_q));
}

struct GlowExtractParams {
    width: u32,
    height: u32,
    threshold: f32,
    _pad0: f32,
};

@group(0) @binding(0) var ge_src_tex: texture_2d<f32>;
@group(0) @binding(1) var ge_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> ge_params: GlowExtractParams;

@compute @workgroup_size(8, 8, 1)
fn cs_optical_glow_extract(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= ge_params.width || gid.y >= ge_params.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    let px = textureLoad(ge_src_tex, coord, 0);
    let px255 = px * 255.0;
    if px255.a <= 1.0 {
        textureStore(ge_dst_tex, coord, vec4<f32>(0.0));
        return;
    }
    let luma = 0.2126 * px255.r + 0.7152 * px255.g + 0.0722 * px255.b;
    let thresh_255 = ge_params.threshold * 255.0;
    if luma > thresh_255 {
        let factor = clamp((luma - thresh_255) / max(255.0 - thresh_255, 1e-4), 0.0, 1.0);
        textureStore(ge_dst_tex, coord, px * factor);
    } else {
        textureStore(ge_dst_tex, coord, vec4<f32>(0.0));
    }
}

struct FilmGrainParams {
    width: u32,
    height: u32,
    seed: u32,
    _pad0: u32,
    amt: f32,
    scale: f32,
    roughness: f32,
    _pad1: f32,
};

@group(0) @binding(0) var fg_src_tex: texture_2d<f32>;
@group(0) @binding(1) var fg_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> fg_params: FilmGrainParams;

fn film_hash_noise(x: f32, y: f32, seed: u32) -> f32 {
    let xi = bitcast<u32>(i32(x));
    let yi = bitcast<u32>(i32(y));
    var h = seed + (xi * 0x9E3779B9u);
    h = h + (yi * 0x85EBCA6Bu);
    h = h ^ (h >> 16u);
    h = h * 0x7FEB352Du;
    h = h ^ (h >> 15u);
    h = h * 0x846CA68Bu;
    h = h ^ (h >> 16u);
    return (f32(h) / 4294967295.0) * 2.0 - 1.0;
}

@compute @workgroup_size(8, 8, 1)
fn cs_film_grain(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= fg_params.width || gid.y >= fg_params.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    let px = textureLoad(fg_src_tex, coord, 0);
    if px.a <= 0.0 || fg_params.amt <= 0.0 {
        textureStore(fg_dst_tex, coord, px);
        return;
    }
    let rgb = px.rgb / px.a;
    let lum = 0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b;
    let weight = clamp(1.0 - abs(lum - 0.45) * 1.6, 0.1, 1.0);
    let gx = f32(gid.x) * fg_params.scale;
    let gy = f32(gid.y) * fg_params.scale;
    let n1 = film_hash_noise(gx, gy, fg_params.seed);
    let n2 = film_hash_noise(gx * 2.13, gy * 2.13, fg_params.seed ^ 0x55555555u);
    let g_val = n1 * (1.0 - fg_params.roughness * 0.5) + n2 * (fg_params.roughness * 0.5);
    let delta = g_val * fg_params.amt * weight;
    let out_rgb = clamp(rgb + vec3<f32>(delta), vec3<f32>(0.0), vec3<f32>(1.0)) * px.a;
    textureStore(fg_dst_tex, coord, vec4<f32>(out_rgb, px.a));
}

struct HalationExtractParams {
    width: u32,
    height: u32,
    threshold: f32,
    _pad0: f32,
};

@group(0) @binding(0) var he_src_tex: texture_2d<f32>;
@group(0) @binding(1) var he_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> he_params: HalationExtractParams;

@compute @workgroup_size(8, 8, 1)
fn cs_halation_extract(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= he_params.width || gid.y >= he_params.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    let px = textureLoad(he_src_tex, coord, 0);
    if px.a <= 0.0 {
        textureStore(he_dst_tex, coord, vec4<f32>(0.0));
        return;
    }
    let rgb = px.rgb / px.a;
    let lum = 0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b;
    var h = 0.0;
    if lum > he_params.threshold {
        let over = (lum - he_params.threshold) / max(1.0 - he_params.threshold, 1e-4);
        h = clamp(over * px.a, 0.0, 1.0);
    }
    textureStore(he_dst_tex, coord, vec4<f32>(h, h, h, 1.0));
}

struct HalationBlurParams {
    width: u32,
    height: u32,
    radius: u32,
    vertical: u32,
};

@group(0) @binding(0) var hb_src_tex: texture_2d<f32>;
@group(0) @binding(1) var hb_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> hb_params: HalationBlurParams;

@compute @workgroup_size(8, 8, 1)
fn cs_halation_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= hb_params.width || gid.y >= hb_params.height {
        return;
    }
    let r = i32(hb_params.radius);
    var sum = 0.0;
    var count = 0u;
    if hb_params.vertical == 0u {
        let x0 = max(i32(gid.x) - r, 0);
        let x1 = min(i32(gid.x) + r, i32(hb_params.width) - 1);
        for (var x = x0; x <= x1; x = x + 1) {
            sum = sum + textureLoad(hb_src_tex, vec2<i32>(x, i32(gid.y)), 0).r;
            count = count + 1u;
        }
    } else {
        let y0 = max(i32(gid.y) - r, 0);
        let y1 = min(i32(gid.y) + r, i32(hb_params.height) - 1);
        for (var y = y0; y <= y1; y = y + 1) {
            sum = sum + textureLoad(hb_src_tex, vec2<i32>(i32(gid.x), y), 0).r;
            count = count + 1u;
        }
    }
    let v = sum / f32(max(count, 1u));
    textureStore(hb_dst_tex, vec2<i32>(gid.xy), vec4<f32>(v, v, v, 1.0));
}
"#;

pub(super) const VFX_DUAL_WGSL: &str = r#"
struct GlowAccParams {
    width: u32,
    height: u32,
    init: u32,
    _pad0: u32,
    weight_half: f32,
    _pad1: f32,
    _pad2: f32,
    _pad3: f32,
};

@group(0) @binding(0) var ga_prev_tex: texture_2d<f32>;
@group(0) @binding(1) var ga_oct_tex: texture_2d<f32>;
@group(0) @binding(2) var ga_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(3) var<uniform> ga_params: GlowAccParams;

@compute @workgroup_size(8, 8, 1)
fn cs_optical_glow_acc(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= ga_params.width || gid.y >= ga_params.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    let oct = textureLoad(ga_oct_tex, coord, 0) * ga_params.weight_half;
    var sum = oct;
    if ga_params.init == 0u {
        sum = sum + textureLoad(ga_prev_tex, coord, 0);
    }
    textureStore(ga_dst_tex, coord, clamp(sum, vec4<f32>(0.0), vec4<f32>(1.0)));
}

struct GlowBlendParams {
    width: u32,
    height: u32,
    blend_screen: u32,
    _pad0: u32,
    intensity: f32,
    _pad1: f32,
    _pad2: f32,
    _pad3: f32,
    tint: vec4<f32>, // r, g, b, a (already 1,1,1,1 if no tint)
};

@group(0) @binding(0) var gb_orig_tex: texture_2d<f32>;
@group(0) @binding(1) var gb_glow_tex: texture_2d<f32>;
@group(0) @binding(2) var gb_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(3) var<uniform> gb_params: GlowBlendParams;

@compute @workgroup_size(8, 8, 1)
fn cs_optical_glow_blend(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= gb_params.width || gid.y >= gb_params.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    let orig = textureLoad(gb_orig_tex, coord, 0);
    // Accumulated glow was stored scaled by 0.5 so 4 octaves (max sum 1.875) fit in Rgba8Unorm.
    var g = textureLoad(gb_glow_tex, coord, 0) * 2.0;
    let ta = gb_params.tint.a;
    g = vec4<f32>(g.rgb * gb_params.tint.rgb * ta, g.a * ta) * gb_params.intensity;
    var out_px: vec4<f32>;
    if gb_params.blend_screen != 0u {
        let gc = clamp(g.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        let rgb = vec3<f32>(1.0) - (vec3<f32>(1.0) - orig.rgb) * (vec3<f32>(1.0) - gc);
        out_px = vec4<f32>(rgb, clamp(orig.a + g.a, 0.0, 1.0));
    } else {
        out_px = clamp(orig + g, vec4<f32>(0.0), vec4<f32>(1.0));
    }
    textureStore(gb_dst_tex, coord, out_px);
}

struct HalationBlendParams {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
    intensity: f32,
    _pad2: f32,
    _pad3: f32,
    _pad4: f32,
    tint: vec4<f32>,
};

@group(0) @binding(0) var hbl_orig_tex: texture_2d<f32>;
@group(0) @binding(1) var hbl_glow_tex: texture_2d<f32>;
@group(0) @binding(2) var hbl_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(3) var<uniform> hbl_params: HalationBlendParams;

@compute @workgroup_size(8, 8, 1)
fn cs_halation_blend(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= hbl_params.width || gid.y >= hbl_params.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    let orig = textureLoad(hbl_orig_tex, coord, 0);
    let h = textureLoad(hbl_glow_tex, coord, 0).r * hbl_params.intensity;
    if orig.a <= 0.0 || h <= 0.001 {
        textureStore(hbl_dst_tex, coord, orig);
        return;
    }
    let add_rgb = hbl_params.tint.rgb * (h * orig.a);
    let out_rgb = clamp(orig.rgb + add_rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    textureStore(hbl_dst_tex, coord, vec4<f32>(out_rgb, orig.a));
}
"#;

pub(super) const DISPLACEMENT_WGSL: &str = r#"
struct DisplacementParams {
    width: u32,
    height: u32,
    map_w: u32,
    map_h: u32,
    channel_x: u32,
    channel_y: u32,
    wrap_mode: u32,
    has_map: u32,
    max_horizontal: f32,
    max_vertical: f32,
    _pad0: f32,
    _pad1: f32,
};

@group(0) @binding(0) var dm_src_tex: texture_2d<f32>;
@group(0) @binding(1) var dm_dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> dm_params: DisplacementParams;
@group(0) @binding(3) var<storage, read> dm_map_words: array<u32>;

fn dm_channel(word: u32, ch: u32) -> f32 {
    let r = f32(word & 0xffu) / 255.0;
    let g = f32((word >> 8u) & 0xffu) / 255.0;
    let b = f32((word >> 16u) & 0xffu) / 255.0;
    let a = f32((word >> 24u) & 0xffu) / 255.0;
    switch ch {
        case 1u: { return g; }
        case 2u: { return b; }
        case 3u: { return a; }
        case 4u: { return 0.2126 * r + 0.7152 * g + 0.0722 * b; }
        default: { return r; }
    }
}

fn dm_rem_euclid(x: f32, m: f32) -> f32 {
    return x - floor(x / m) * m;
}

@compute @workgroup_size(8, 8, 1)
fn cs_displacement_map(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= dm_params.width || gid.y >= dm_params.height {
        return;
    }
    let w = f32(dm_params.width);
    let h = f32(dm_params.height);
    let fx = f32(gid.x);
    let fy = f32(gid.y);
    let u = fx / w;
    let v = fy / h;

    var val_x = 0.5;
    var val_y = 0.5;
    if dm_params.has_map != 0u {
        let mx = min(u32(u * f32(dm_params.map_w)), dm_params.map_w - 1u);
        let my = min(u32(v * f32(dm_params.map_h)), dm_params.map_h - 1u);
        let idx = my * dm_params.map_w + mx;
        if idx < arrayLength(&dm_map_words) {
            let word = dm_map_words[idx];
            val_x = dm_channel(word, dm_params.channel_x);
            val_y = dm_channel(word, dm_params.channel_y);
        }
    } else {
        val_x = sin(u * 20.0 + v * 10.0) * 0.5 + 0.5;
        val_y = cos(v * 20.0 + u * 10.0) * 0.5 + 0.5;
    }

    var sx = fx + (val_x - 0.5) * 2.0 * dm_params.max_horizontal;
    var sy = fy + (val_y - 0.5) * 2.0 * dm_params.max_vertical;
    if dm_params.wrap_mode != 0u {
        sx = dm_rem_euclid(sx, w);
        sy = dm_rem_euclid(sy, h);
    } else {
        sx = clamp(sx, 0.0, w - 1.0);
        sy = clamp(sy, 0.0, h - 1.0);
    }
    let x0 = u32(floor(sx));
    let y0 = u32(floor(sy));
    let x1 = min(x0 + 1u, dm_params.width - 1u);
    let y1 = min(y0 + 1u, dm_params.height - 1u);
    let tx = sx - f32(x0);
    let ty = sy - f32(y0);
    let p00 = textureLoad(dm_src_tex, vec2<i32>(i32(x0), i32(y0)), 0);
    let p10 = textureLoad(dm_src_tex, vec2<i32>(i32(x1), i32(y0)), 0);
    let p01 = textureLoad(dm_src_tex, vec2<i32>(i32(x0), i32(y1)), 0);
    let p11 = textureLoad(dm_src_tex, vec2<i32>(i32(x1), i32(y1)), 0);
    let top = p00 * (1.0 - tx) + p10 * tx;
    let bot = p01 * (1.0 - tx) + p11 * tx;
    let val = top * (1.0 - ty) + bot * ty;
    textureStore(dm_dst_tex, vec2<i32>(gid.xy), clamp(val, vec4<f32>(0.0), vec4<f32>(1.0)));
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct RadialBlurUniforms {
    width: u32,
    height: u32,
    method: u32,
    max_samples: u32,
    amount: f32,
    center_x: f32,
    center_y: f32,
    _pad0: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MotionBlurUniforms {
    width: u32,
    height: u32,
    samples: u32,
    kernel_kind: u32,
    dx_total: f32,
    dy_total: f32,
    _pad0: f32,
    _pad1: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct LensCorrectionUniforms {
    width: u32,
    height: u32,
    has_vignette: u32,
    _pad0: u32,
    center_scale: [f32; 4],
    radial_k: [f32; 4],
    tang_tca: [f32; 4],
    vig_poly: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GlowExtractUniforms {
    width: u32,
    height: u32,
    threshold: f32,
    _pad0: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GlowAccUniforms {
    width: u32,
    height: u32,
    init: u32,
    _pad0: u32,
    weight_half: f32,
    _pad1: f32,
    _pad2: f32,
    _pad3: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GlowBlendUniforms {
    width: u32,
    height: u32,
    blend_screen: u32,
    _pad0: u32,
    intensity: f32,
    _pad1: f32,
    _pad2: f32,
    _pad3: f32,
    tint: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FilmGrainUniforms {
    width: u32,
    height: u32,
    seed: u32,
    _pad0: u32,
    amt: f32,
    scale: f32,
    roughness: f32,
    _pad1: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct HalationExtractUniforms {
    width: u32,
    height: u32,
    threshold: f32,
    _pad0: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct HalationBlurUniforms {
    width: u32,
    height: u32,
    radius: u32,
    vertical: u32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct HalationBlendUniforms {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
    intensity: f32,
    _pad2: f32,
    _pad3: f32,
    _pad4: f32,
    tint: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct DisplacementUniforms {
    width: u32,
    height: u32,
    map_w: u32,
    map_h: u32,
    channel_x: u32,
    channel_y: u32,
    wrap_mode: u32,
    has_map: u32,
    max_horizontal: f32,
    max_vertical: f32,
    _pad0: f32,
    _pad1: f32,
}

pub(crate) struct VfxBasicPipelines {
    pub(crate) radial_blur_pipeline: wgpu::ComputePipeline,
    pub(crate) motion_blur_pipeline: wgpu::ComputePipeline,
    pub(crate) lens_correction_pipeline: wgpu::ComputePipeline,
    pub(crate) optical_glow_extract_pipeline: wgpu::ComputePipeline,
    pub(crate) film_grain_pipeline: wgpu::ComputePipeline,
    pub(crate) halation_extract_pipeline: wgpu::ComputePipeline,
    pub(crate) halation_blur_pipeline: wgpu::ComputePipeline,
}

impl VfxBasicPipelines {
    pub(crate) fn new(
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
        basic_layout: &wgpu::PipelineLayout,
    ) -> Self {
        let basic_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_vfx_basic_shader"),
            source: wgpu::ShaderSource::Wgsl(VFX_BASIC_WGSL.into()),
        });
        let make_basic = |label, entry_point| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(basic_layout),
                module: &basic_shader,
                entry_point,
                compilation_options: Default::default(),
                cache,
            })
        };
        Self {
            radial_blur_pipeline: make_basic("compute_radial_blur_pipeline", "cs_radial_blur"),
            motion_blur_pipeline: make_basic("compute_motion_blur_pipeline", "cs_motion_blur"),
            lens_correction_pipeline: make_basic(
                "compute_lens_correction_pipeline",
                "cs_lens_correction",
            ),
            optical_glow_extract_pipeline: make_basic(
                "compute_optical_glow_extract_pipeline",
                "cs_optical_glow_extract",
            ),
            film_grain_pipeline: make_basic("compute_film_grain_pipeline", "cs_film_grain"),
            halation_extract_pipeline: make_basic(
                "compute_halation_extract_pipeline",
                "cs_halation_extract",
            ),
            halation_blur_pipeline: make_basic(
                "compute_halation_blur_pipeline",
                "cs_halation_blur",
            ),
        }
    }
}

pub(crate) struct VfxDualPipelines {
    pub(crate) optical_glow_acc_pipeline: wgpu::ComputePipeline,
    pub(crate) optical_glow_blend_pipeline: wgpu::ComputePipeline,
    pub(crate) halation_blend_pipeline: wgpu::ComputePipeline,
}

impl VfxDualPipelines {
    pub(crate) fn new(
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
        dual_bgl: &wgpu::BindGroupLayout,
    ) -> Self {
        let dual_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_vfx_dual_shader"),
            source: wgpu::ShaderSource::Wgsl(VFX_DUAL_WGSL.into()),
        });
        let dual_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vfx_dual_pipeline_layout"),
            bind_group_layouts: &[dual_bgl],
            push_constant_ranges: &[],
        });
        let make_dual = |label, entry_point| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&dual_layout),
                module: &dual_shader,
                entry_point,
                compilation_options: Default::default(),
                cache,
            })
        };
        Self {
            optical_glow_acc_pipeline: make_dual(
                "compute_optical_glow_acc_pipeline",
                "cs_optical_glow_acc",
            ),
            optical_glow_blend_pipeline: make_dual(
                "compute_optical_glow_blend_pipeline",
                "cs_optical_glow_blend",
            ),
            halation_blend_pipeline: make_dual(
                "compute_halation_blend_pipeline",
                "cs_halation_blend",
            ),
        }
    }
}

pub(crate) fn create_displacement_pipeline(
    device: &wgpu::Device,
    cache: Option<&wgpu::PipelineCache>,
    storage_bgl: &wgpu::BindGroupLayout,
) -> wgpu::ComputePipeline {
    let dm_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("rust_motion_displacement_shader"),
        source: wgpu::ShaderSource::Wgsl(DISPLACEMENT_WGSL.into()),
    });
    let dm_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("displacement_pipeline_layout"),
        bind_group_layouts: &[storage_bgl],
        push_constant_ranges: &[],
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("compute_displacement_map_pipeline"),
        layout: Some(&dm_layout),
        module: &dm_shader,
        entry_point: "cs_displacement_map",
        compilation_options: Default::default(),
        cache,
    })
}

impl WgpuBackend {
    #[allow(clippy::too_many_arguments)]
    fn dispatch_basic_vfx<T: bytemuck::Pod>(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        label: &'static str,
        uniform: &T,
        pick: impl FnOnce(&VfxBasicPipelines) -> &wgpu::ComputePipeline,
    ) {
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck_cast(std::slice::from_ref(uniform)),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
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
        let vfx = self
            .ctx
            .compute
            .vfx_basic(&self.ctx.device, self.ctx.pipeline_cache());
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(label),
            timestamp_writes: None,
        });
        pass.set_pipeline(pick(vfx));
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_dual_vfx<T: bytemuck::Pod>(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_a_view: &wgpu::TextureView,
        src_b_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        label: &'static str,
        uniform: &T,
        pick: impl FnOnce(&VfxDualPipelines) -> &wgpu::ComputePipeline,
    ) {
        let dual_bgl = self
            .ctx
            .compute
            .apply_mask_bind_group_layout(&self.ctx.device);
        let vfx = self
            .ctx
            .compute
            .vfx_dual(&self.ctx.device, self.ctx.pipeline_cache());
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck_cast(std::slice::from_ref(uniform)),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: dual_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src_a_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(src_b_view),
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
            label: Some(label),
            timestamp_writes: None,
        });
        pass.set_pipeline(pick(vfx));
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_radial_blur_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        amount: f32,
        spin: bool,
        center_x: f32,
        center_y: f32,
    ) {
        let u = RadialBlurUniforms {
            width,
            height,
            method: u32::from(spin),
            max_samples: 256,
            amount,
            center_x,
            center_y,
            _pad0: 0.0,
        };
        self.dispatch_basic_vfx(
            encoder,
            src_view,
            dst_view,
            width,
            height,
            "compute_radial_blur",
            &u,
            |v| &v.radial_blur_pipeline,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_motion_blur_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        dx_total: f32,
        dy_total: f32,
        samples: u32,
        kernel_kind: u32,
    ) {
        let u = MotionBlurUniforms {
            width,
            height,
            samples,
            kernel_kind,
            dx_total,
            dy_total,
            _pad0: 0.0,
            _pad1: 0.0,
        };
        self.dispatch_basic_vfx(
            encoder,
            src_view,
            dst_view,
            width,
            height,
            "compute_motion_blur",
            &u,
            |v| &v.motion_blur_pipeline,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_lens_correction_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        distortion: [f32; 4],
        vignette: [f32; 3],
        tca: [f32; 2],
        center: [f32; 2],
    ) {
        let w = width as f32;
        let h = height as f32;
        let max_dim = w.max(h).max(1.0);
        let half_diag = (w * w + h * h).sqrt() * 0.5;
        let scale = (half_diag / max_dim) * max_dim;
        let inv_scale = 1.0 / scale.max(1e-6);
        let has_vignette = vignette.iter().any(|&v| v != 0.0);
        let u = LensCorrectionUniforms {
            width,
            height,
            has_vignette: u32::from(has_vignette),
            _pad0: 0,
            center_scale: [center[0] * w, center[1] * h, inv_scale, scale],
            radial_k: [distortion[0], distortion[1], distortion[2], 0.0],
            tang_tca: [distortion[3], 0.0, 1.0 + tca[0], 1.0 + tca[1]],
            vig_poly: [vignette[0], vignette[1], vignette[2], 0.0],
        };
        self.dispatch_basic_vfx(
            encoder,
            src_view,
            dst_view,
            width,
            height,
            "compute_lens_correction",
            &u,
            |v| &v.lens_correction_pipeline,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_optical_glow_extract_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        threshold: f32,
    ) {
        let u = GlowExtractUniforms {
            width,
            height,
            threshold,
            _pad0: 0.0,
        };
        self.dispatch_basic_vfx(
            encoder,
            src_view,
            dst_view,
            width,
            height,
            "compute_optical_glow_extract",
            &u,
            |v| &v.optical_glow_extract_pipeline,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_optical_glow_acc_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        prev_view: &wgpu::TextureView,
        oct_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        weight: f32,
        init: bool,
    ) {
        let u = GlowAccUniforms {
            width,
            height,
            init: u32::from(init),
            _pad0: 0,
            weight_half: weight * 0.5,
            _pad1: 0.0,
            _pad2: 0.0,
            _pad3: 0.0,
        };
        self.dispatch_dual_vfx(
            encoder,
            prev_view,
            oct_view,
            dst_view,
            width,
            height,
            "compute_optical_glow_acc",
            &u,
            |v| &v.optical_glow_acc_pipeline,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_optical_glow_blend_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        orig_view: &wgpu::TextureView,
        glow_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        intensity: f32,
        blend_screen: bool,
        tint: [f32; 4],
    ) {
        let u = GlowBlendUniforms {
            width,
            height,
            blend_screen: u32::from(blend_screen),
            _pad0: 0,
            intensity,
            _pad1: 0.0,
            _pad2: 0.0,
            _pad3: 0.0,
            tint,
        };
        self.dispatch_dual_vfx(
            encoder,
            orig_view,
            glow_view,
            dst_view,
            width,
            height,
            "compute_optical_glow_blend",
            &u,
            |v| &v.optical_glow_blend_pipeline,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_displacement_map_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        map_w: u32,
        map_h: u32,
        channel_x: u32,
        channel_y: u32,
        wrap_mode: u32,
        max_horizontal: f32,
        max_vertical: f32,
        map_words: &[u32],
    ) {
        let has_map = !map_words.is_empty() && map_w > 0 && map_h > 0;
        let u = DisplacementUniforms {
            width,
            height,
            map_w: if has_map { map_w } else { width },
            map_h: if has_map { map_h } else { height },
            channel_x,
            channel_y,
            wrap_mode,
            has_map: u32::from(has_map),
            max_horizontal,
            max_vertical,
            _pad0: 0.0,
            _pad1: 0.0,
        };
        let uniform_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_displacement_uniforms"),
                contents: bytemuck_cast(&[u]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let dummy = [0u32];
        let words = if has_map { map_words } else { &dummy };
        let map_buf = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compute_displacement_map_buf"),
                contents: bytemuck_cast(words),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let storage_bgl = self.ctx.compute.lut3d_bind_group_layout(&self.ctx.device);
        let pipeline = self
            .ctx
            .compute
            .vfx_displacement(&self.ctx.device, self.ctx.pipeline_cache());
        let bg = self
            .ctx
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compute_displacement_bg"),
                layout: storage_bgl,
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
                        resource: map_buf.as_entire_binding(),
                    },
                ],
            });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("compute_displacement_map"),
            timestamp_writes: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_film_grain_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        grain_amount: f32,
        grain_size: f32,
        grain_roughness: f32,
        grain_seed: u32,
    ) {
        let u = FilmGrainUniforms {
            width,
            height,
            seed: grain_seed,
            _pad0: 0,
            amt: (grain_amount / 100.0).clamp(0.0, 1.0) * 0.35,
            scale: 1.0 / (0.6 + (grain_size / 100.0).clamp(0.0, 1.0) * 2.4),
            roughness: (grain_roughness / 100.0).clamp(0.0, 1.0),
            _pad1: 0.0,
        };
        self.dispatch_basic_vfx(
            encoder,
            src_view,
            dst_view,
            width,
            height,
            "compute_film_grain",
            &u,
            |v| &v.film_grain_pipeline,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_halation_extract_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        threshold: f32,
    ) {
        let u = HalationExtractUniforms {
            width,
            height,
            threshold,
            _pad0: 0.0,
        };
        self.dispatch_basic_vfx(
            encoder,
            src_view,
            dst_view,
            width,
            height,
            "compute_halation_extract",
            &u,
            |v| &v.halation_extract_pipeline,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_halation_blur_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        radius: u32,
        vertical: bool,
    ) {
        let u = HalationBlurUniforms {
            width,
            height,
            radius,
            vertical: u32::from(vertical),
        };
        self.dispatch_basic_vfx(
            encoder,
            src_view,
            dst_view,
            width,
            height,
            "compute_halation_blur",
            &u,
            |v| &v.halation_blur_pipeline,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_halation_blend_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        orig_view: &wgpu::TextureView,
        glow_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        intensity: f32,
        tint: [f32; 4],
    ) {
        let u = HalationBlendUniforms {
            width,
            height,
            _pad0: 0,
            _pad1: 0,
            intensity,
            _pad2: 0.0,
            _pad3: 0.0,
            _pad4: 0.0,
            tint,
        };
        self.dispatch_dual_vfx(
            encoder,
            orig_view,
            glow_view,
            dst_view,
            width,
            height,
            "compute_halation_blend",
            &u,
            |v| &v.halation_blend_pipeline,
        );
    }
}
