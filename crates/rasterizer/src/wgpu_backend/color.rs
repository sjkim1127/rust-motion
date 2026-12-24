//! The compute kernels of the colour and photo filters (see `render_ir::color_ops`
//! and `render_ir::photo_ops`).

use super::oil_paint;
use super::planes::PlanePipelines;
use super::reduce_noise;
use super::types::bytemuck_cast;
use super::{WgpuBackend, RENDER_FORMAT};
use wgpu::util::DeviceExt;

/// Every formula mirrors `tiny_skia_backend::filters`, which works on 8-bit
/// premultiplied pixels and rounds after each filter.
use crate::render_ir::photo_ops::{
    crystallize_values, extrude_values, relight_values, SEPARABLE_BLUR_KIND, VARIABLE_BLUR_LEVELS,
};

const COLOR_WGSL: &str = r#"
struct Size {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> size: Size;
@group(0) @binding(3) var<storage, read> values: array<f32>;

const STRIDE: u32 = 16u;

fn load_bytes(coord: vec2<i32>) -> vec4<f32> {
    return floor(textureLoad(src_tex, coord, 0) * 255.0 + 0.5);
}

fn store_bytes(coord: vec2<i32>, pixel: vec4<f32>) {
    textureStore(dst_tex, coord, pixel / 255.0);
}

@compute @workgroup_size(8, 8, 1)
fn cs_channel_table(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    let pixel = load_bytes(coord);
    let row = u32(pixel.a) * 256u;
    let r = (u32(values[row + u32(pixel.r)])) & 255u;
    let g = (u32(values[row + u32(pixel.g)]) >> 8u) & 255u;
    let b = (u32(values[row + u32(pixel.b)]) >> 16u) & 255u;
    store_bytes(coord, vec4<f32>(f32(r), f32(g), f32(b), pixel.a));
}

fn round_half_up(value: vec3<f32>, alpha: f32) -> vec3<f32> {
    return clamp(floor(value + 0.5), vec3<f32>(0.0), vec3<f32>(alpha));
}

fn luma601(c: vec3<f32>) -> f32 {
    return 0.299 * c.r + 0.587 * c.g + 0.114 * c.b;
}

fn hue_rotate(rgb: vec3<f32>, shift: f32) -> vec3<f32> {
    let high = max(rgb.r, max(rgb.g, rgb.b));
    let low = min(rgb.r, min(rgb.g, rgb.b));
    let delta = high - low;
    var saturation = 0.0;
    if high > 0.0 {
        saturation = delta / high;
    }
    var hue = 0.0;
    if abs(delta) >= 1e-6 {
        if abs(high - rgb.r) < 1e-6 {
            hue = 60.0 * (((rgb.g - rgb.b) / delta) % 6.0);
        } else if abs(high - rgb.g) < 1e-6 {
            hue = 60.0 * ((rgb.b - rgb.r) / delta + 2.0);
        } else {
            hue = 60.0 * ((rgb.r - rgb.g) / delta + 4.0);
        }
    }
    if hue < 0.0 {
        hue += 360.0;
    }
    hue = (hue + shift) % 360.0;
    let c = high * saturation;
    let x = c * (1.0 - abs(((hue / 60.0) % 2.0) - 1.0));
    let m = high - c;
    var out = vec3<f32>(c, 0.0, x);
    switch u32(hue / 60.0) {
        case 0u: { out = vec3<f32>(c, x, 0.0); }
        case 1u: { out = vec3<f32>(x, c, 0.0); }
        case 2u: { out = vec3<f32>(0.0, c, x); }
        case 3u: { out = vec3<f32>(0.0, x, c); }
        case 4u: { out = vec3<f32>(x, 0.0, c); }
        default: {}
    }
    return out + vec3<f32>(m);
}

fn vignette_factor(base: u32, gid: vec2<u32>) -> f32 {
    let offset = values[base + 1u];
    let darkness = values[base + 2u];
    let roundness = values[base + 3u];
    let uv = (vec2<f32>(gid) + vec2<f32>(0.5)) / vec2<f32>(f32(size.width), f32(size.height));
    let p = 2.0 * abs(uv - vec2<f32>(0.5));
    let d = (1.0 - roundness) * max(p.x, p.y) + roundness * length(p);
    if d <= offset {
        return 1.0;
    }
    let max_diag = (1.0 - roundness) + roundness * sqrt(2.0);
    let t = clamp((d - offset) / max(max_diag - offset, 1e-5), 0.0, 1.0);
    return 1.0 - darkness * (t * t * (3.0 - 2.0 * t));
}

fn color_key(base: u32, pixel: vec4<f32>) -> vec4<f32> {
    let alpha = pixel.a;
    if alpha <= 0.25 {
        return pixel;
    }
    var u = pixel.rgb / alpha;
    let key = vec3<f32>(values[base + 1u], values[base + 2u], values[base + 3u]);
    let similarity = values[base + 4u];
    let smoothness = values[base + 5u];
    let spill = values[base + 6u];
    let edge0 = max(similarity - smoothness, 0.0);
    let edge1 = min(similarity + smoothness, 1.0);
    let diff = u - key;
    let dist = clamp(sqrt(dot(diff, diff)) / sqrt(3.0), 0.0, 1.0);
    var mask = 0.0;
    if edge1 > edge0 {
        let t = clamp((dist - edge0) / (edge1 - edge0), 0.0, 1.0);
        mask = t * t * (3.0 - 2.0 * t);
    } else if dist >= similarity {
        mask = 1.0;
    }
    if spill > 0.0 {
        if key.g > key.r && key.g > key.b {
            let limit = (u.r + u.b) / 2.0;
            if u.g > limit {
                u.g = u.g * (1.0 - spill) + limit * spill;
            }
        } else if key.b > key.r && key.b > key.g {
            let limit = (u.r + u.g) / 2.0;
            if u.b > limit {
                u.b = u.b * (1.0 - spill) + limit * spill;
            }
        } else if key.r > key.g && key.r > key.b {
            let limit = (u.g + u.b) / 2.0;
            if u.r > limit {
                u.r = u.r * (1.0 - spill) + limit * spill;
            }
        }
    }
    let new_alpha = clamp(floor(alpha * mask + 0.5), 0.0, 255.0);
    return vec4<f32>(round_half_up(u * new_alpha, new_alpha), new_alpha);
}

// Straight-colour adjustments, mirroring `rust_motion_color::adjust` on 0..1 values.

fn luminosity(c: vec3<f32>) -> f32 {
    return 0.3 * c.r + 0.59 * c.g + 0.11 * c.b;
}

fn max3(c: vec3<f32>) -> f32 {
    return max(c.r, max(c.g, c.b));
}

fn min3(c: vec3<f32>) -> f32 {
    return min(c.r, min(c.g, c.b));
}

fn set_lum(color: vec3<f32>, level: f32) -> vec3<f32> {
    var c = color + vec3<f32>(level - luminosity(color));
    let l = luminosity(c);
    let low = min3(c);
    let high = max3(c);
    if low < 0.0 {
        let d = l - low;
        if l > 0.0 && d > 0.0 {
            c = vec3<f32>(l) + (c - vec3<f32>(l)) * l / d;
        } else {
            c = vec3<f32>(l);
        }
    }
    if high > 1.0 {
        let d = high - l;
        if l < 1.0 && d > 0.0 {
            c = vec3<f32>(l) + (c - vec3<f32>(l)) * (1.0 - l) / d;
        } else {
            c = vec3<f32>(l);
        }
    }
    return c;
}

// `pow` is undefined for a zero base in WGSL; every exponent used here is positive.
fn power(base: f32, exponent: f32) -> f32 {
    if base <= 0.0 {
        return 0.0;
    }
    return pow(base, exponent);
}

fn srgb_decode(v: f32) -> f32 {
    let x = max(v, 0.0);
    if x <= 0.04045 {
        return x / 12.92;
    }
    return pow((x + 0.055) / 1.055, 2.4);
}

fn srgb_encode(v: f32) -> f32 {
    let x = max(v, 0.0);
    if x <= 0.0031308 {
        return x * 12.92;
    }
    return 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}

fn decode3(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(srgb_decode(c.r), srgb_decode(c.g), srgb_decode(c.b));
}

fn encode3(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(srgb_encode(c.r), srgb_encode(c.g), srgb_encode(c.b));
}

fn value3(at: u32) -> vec3<f32> {
    return vec3<f32>(values[at], values[at + 1u], values[at + 2u]);
}

fn rows(at: u32, c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(value3(at), c), dot(value3(at + 3u), c), dot(value3(at + 6u), c));
}

// Positive remainder, like Rust's `rem_euclid`.
fn wrap(v: f32, period: f32) -> f32 {
    return v - floor(v / period) * period;
}

fn rgb_to_hsl(c: vec3<f32>) -> vec3<f32> {
    let high = max3(c);
    let low = min3(c);
    let l = (high + low) / 2.0;
    if abs(high - low) < 1e-7 {
        return vec3<f32>(0.0, 0.0, l);
    }
    let d = high - low;
    var s = d / (high + low);
    if l > 0.5 {
        s = d / (2.0 - high - low);
    }
    var h: f32;
    if high == c.r {
        h = wrap((c.g - c.b) / d, 6.0);
    } else if high == c.g {
        h = (c.b - c.r) / d + 2.0;
    } else {
        h = (c.r - c.g) / d + 4.0;
    }
    return vec3<f32>(h / 6.0, s, l);
}

fn hue_channel(p: f32, q: f32, turn: f32) -> f32 {
    let t = wrap(turn, 1.0);
    if t < 1.0 / 6.0 {
        return p + (q - p) * 6.0 * t;
    }
    if t < 0.5 {
        return q;
    }
    if t < 2.0 / 3.0 {
        return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
    }
    return p;
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> vec3<f32> {
    if s <= 0.0 {
        return vec3<f32>(l);
    }
    var q = l + s - l * s;
    if l < 0.5 {
        q = l * (1.0 + s);
    }
    let p = 2.0 * l - q;
    return vec3<f32>(hue_channel(p, q, h + 1.0 / 3.0), hue_channel(p, q, h),
                     hue_channel(p, q, h - 1.0 / 3.0));
}

const HUE_TABLE_LEN: u32 = 4096u;

fn hue_table(at: u32, v: f32) -> f32 {
    let x = clamp(v, 0.0, 1.0) * f32(HUE_TABLE_LEN - 1u);
    let i = u32(floor(x));
    let j = min(i + 1u, HUE_TABLE_LEN - 1u);
    let f = x - f32(i);
    return values[at + i] * (1.0 - f) + values[at + j] * f;
}

fn lightened(v: vec3<f32>, l: f32) -> vec3<f32> {
    if l > 0.0 {
        return v + (vec3<f32>(1.0) - v) * l;
    }
    return v * (1.0 + l);
}

fn hue_saturation(base: u32, c: vec3<f32>) -> vec3<f32> {
    var shift = vec3<f32>(0.0);
    if values[base + 5u] > 0.5 {
        let data = u32(values[base + 15u]);
        let h = rgb_to_hsl(c).x;
        shift = vec3<f32>(hue_table(data, h), hue_table(data + HUE_TABLE_LEN, h),
                          hue_table(data + 2u * HUE_TABLE_LEN, h));
    }
    let hue = values[base + 1u] + shift.x;
    let s = clamp(values[base + 2u] / 100.0 + shift.y, -1.0, 1.0);
    let l = clamp(values[base + 3u] / 100.0, -1.0, 1.0);
    var out: vec3<f32>;
    if values[base + 4u] > 0.5 {
        let lightness = rgb_to_hsl(c).z;
        out = hsl_to_rgb(wrap(hue, 360.0) / 360.0, min(abs(s), 1.0),
                         lightened(vec3<f32>(lightness), l).x);
    } else {
        let hsl = rgb_to_hsl(lightened(c, l));
        var saturation = hsl.y * (1.0 + s);
        if s > 0.0 {
            saturation = hsl.y / max(1.0 - s, 1.0 / 512.0);
        }
        out = hsl_to_rgb(wrap(hsl.x + hue / 360.0, 1.0), clamp(saturation, 0.0, 1.0), hsl.z);
    }
    let range = clamp(shift.z, -1.0, 1.0);
    var toward = min3(out);
    if range > 0.0 {
        toward = max3(out);
    }
    return out + (vec3<f32>(toward) - out) * abs(range);
}

fn vibrance_skin(h: f32) -> f32 {
    if h <= 30.0 {
        return 1.0;
    }
    if h < 45.0 {
        return (45.0 - h) / 15.0;
    }
    if h < 300.0 {
        return 0.0;
    }
    return (h - 300.0) / 60.0;
}

fn vibrance_linear(c: vec3<f32>, v: f32) -> vec3<f32> {
    let high = max3(c);
    let low = min3(c);
    if high <= 0.0 || high - low <= 1e-9 {
        return c;
    }
    let t = 1.0 - low / high;
    let shape = t * (1.0 - t) * (2.0 - t + t * t) * high * max(1.0 - high, 0.0);
    var t2: f32;
    var v2: f32;
    if v < 0.0 {
        let a = -v;
        t2 = t * (1.0 - a / 4.0) * (1.0 - a + a * t * (1.0 + t) / 2.0);
        v2 = high - a * shape;
    } else {
        let d = high - low;
        var h: f32;
        if high == c.r {
            h = wrap((c.g - c.b) / d, 6.0);
        } else if high == c.g {
            h = (c.b - c.r) / d + 2.0;
        } else {
            h = (c.r - c.g) / d + 4.0;
        }
        let w = vibrance_skin(h * 60.0);
        let a = v * (1.0 - w) + 0.64 * power(v, 1.6) * w;
        let boost = (0.5001 * a + 0.0887 * a * a) * power(t, 0.4374) * power(1.0 - t, 0.7573)
            * exp((-0.8113 + 0.5154 * a + 2.8026 * (1.0 - t)) * max(1.0 - high, 0.0));
        t2 = min(t * (1.0 + boost), 1.0);
        v2 = high + v / 4.0 * shape;
    }
    let m2 = v2 * (1.0 - t2);
    let k = (v2 - m2) / (high - low);
    return vec3<f32>(m2) + (c - vec3<f32>(low)) * k;
}

fn vibrance(base: u32, c: vec3<f32>) -> vec3<f32> {
    let v = values[base + 1u];
    let s = values[base + 2u];
    var l = decode3(c);
    if v != 0.0 {
        l = vibrance_linear(l, v);
    }
    if s != 0.0 {
        let grey = 0.288 * l.r + 0.712 * l.g;
        l = clamp(vec3<f32>(grey) + (1.0 + s) * (l - vec3<f32>(grey)),
                  vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return encode3(clamp(l, vec3<f32>(0.0), vec3<f32>(1.0)));
}

fn black_white(base: u32, c: vec3<f32>) -> vec3<f32> {
    let high = max3(c);
    let low = min3(c);
    let mid = c.r + c.g + c.b - high - low;
    var primary = 4u;
    if c.r >= c.g && c.r >= c.b {
        primary = 0u;
    } else if c.g >= c.b {
        primary = 2u;
    }
    var secondary = 5u;
    if c.b <= c.r && c.b <= c.g {
        secondary = 1u;
    } else if c.r <= c.g {
        secondary = 3u;
    }
    let weights = base + 2u;
    let grey = clamp(low + (mid - low) * values[weights + secondary] / 100.0
                     + (high - mid) * values[weights + primary] / 100.0, 0.0, 1.0);
    if values[base + 1u] > 0.5 {
        return clamp(set_lum(value3(base + 8u), grey), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return vec3<f32>(grey);
}

fn selective_color(base: u32, c: vec3<f32>) -> vec3<f32> {
    let data = u32(values[base + 15u]);
    let relative = values[base + 1u] > 0.5;
    let high = max3(c);
    let low = min3(c);
    let mid = c.r + c.g + c.b - high - low;
    let top = vec3<f32>(high - mid) * step(vec3<f32>(high), c);
    let bottom = vec3<f32>(mid - low) * step(c, vec3<f32>(low));
    var weights = array<f32, 9>(
        top.r, bottom.b, top.g, bottom.r, top.b, bottom.g,
        max((low - 0.5) * 2.0, 0.0),
        clamp(1.0 - abs(high - 0.5) - abs(low - 0.5), 0.0, 1.0),
        max((0.5 - high) * 2.0, 0.0),
    );
    var delta = vec3<f32>(0.0);
    for (var r = 0u; r < 9u; r++) {
        let weight = weights[r];
        if weight <= 0.0 {
            continue;
        }
        let black = values[data + r * 4u + 3u] / 100.0;
        let amount = value3(data + r * 4u) / 100.0 + vec3<f32>(black);
        // All three inks at once: FXC cannot compile writes to a component
        // picked by a loop variable inside this loop.
        let ink = vec3<f32>(1.0) - c;
        var scale = ink;
        if !relative {
            let one = vec3<f32>(1.0);
            let up = min(2.0 * (one - ink), one);
            let down = min(2.0 * ink, one);
            scale = select(down, up, amount > vec3<f32>(0.0));
        }
        delta += amount * scale * weight;
    }
    return clamp(c - delta, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn gradient_map(base: u32, c: vec3<f32>) -> vec3<f32> {
    let data = u32(values[base + 15u]);
    let count = u32(values[base + 3u]);
    var t = luminosity(c);
    if values[base + 1u] > 0.5 {
        t = 1.0 - t;
    }
    var out = vec3<f32>(t);
    if count == 1u {
        out = value3(data + 1u);
    } else if count > 1u {
        if t <= values[data] {
            out = value3(data + 1u);
        } else {
            out = value3(data + (count - 1u) * 4u + 1u);
            for (var i = 1u; i < count; i++) {
                let end = values[data + i * 4u];
                if t <= end {
                    let start = values[data + (i - 1u) * 4u];
                    var k = 0.0;
                    if end > start {
                        k = (t - start) / (end - start);
                    }
                    let from_color = value3(data + (i - 1u) * 4u + 1u);
                    out = from_color + (value3(data + i * 4u + 1u) - from_color) * k;
                    break;
                }
            }
        }
    }
    let dither = values[base + 2u];
    if dither != 0.0 {
        out = clamp(out + vec3<f32>(dither), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return out;
}

fn lookup_at(data: u32, n: u32, i: vec3<u32>) -> vec3<f32> {
    return value3(data + ((i.z * n + i.y) * n + i.x) * 3u);
}

fn color_lookup(base: u32, c: vec3<f32>) -> vec3<f32> {
    let data = u32(values[base + 15u]);
    let n = u32(values[base + 1u]);
    let pos = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * f32(n - 1u);
    let i0 = min(vec3<u32>(floor(pos)), vec3<u32>(n - 2u));
    let f = pos - vec3<f32>(i0);
    let c000 = lookup_at(data, n, i0);
    let c100 = lookup_at(data, n, i0 + vec3<u32>(1u, 0u, 0u));
    let c010 = lookup_at(data, n, i0 + vec3<u32>(0u, 1u, 0u));
    let c001 = lookup_at(data, n, i0 + vec3<u32>(0u, 0u, 1u));
    let c110 = lookup_at(data, n, i0 + vec3<u32>(1u, 1u, 0u));
    let c101 = lookup_at(data, n, i0 + vec3<u32>(1u, 0u, 1u));
    let c011 = lookup_at(data, n, i0 + vec3<u32>(0u, 1u, 1u));
    let c111 = lookup_at(data, n, i0 + vec3<u32>(1u, 1u, 1u));
    var out: vec3<f32>;
    if values[base + 2u] > 0.5 {
        if f.r > f.g {
            if f.g > f.b {
                out = (1.0 - f.r) * c000 + (f.r - f.g) * c100 + (f.g - f.b) * c110 + f.b * c111;
            } else if f.r > f.b {
                out = (1.0 - f.r) * c000 + (f.r - f.b) * c100 + (f.b - f.g) * c101 + f.g * c111;
            } else {
                out = (1.0 - f.b) * c000 + (f.b - f.r) * c001 + (f.r - f.g) * c101 + f.g * c111;
            }
        } else if f.b > f.g {
            out = (1.0 - f.b) * c000 + (f.b - f.g) * c001 + (f.g - f.r) * c011 + f.r * c111;
        } else if f.b > f.r {
            out = (1.0 - f.g) * c000 + (f.g - f.b) * c010 + (f.b - f.r) * c011 + f.r * c111;
        } else {
            out = (1.0 - f.g) * c000 + (f.g - f.r) * c010 + (f.r - f.b) * c110 + f.b * c111;
        }
    } else {
        let c00 = mix(c000, c100, f.r);
        let c10 = mix(c010, c110, f.r);
        let c01 = mix(c001, c101, f.r);
        let c11 = mix(c011, c111, f.r);
        out = mix(mix(c00, c10, f.g), mix(c01, c11, f.g), f.b);
    }
    let dither = values[base + 3u];
    if dither != 0.0 {
        out = clamp(out + vec3<f32>(dither), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return out;
}

const TONE_LUT_LEN: u32 = 4096u;

// `lut` of the CPU reference: a table over 0..1.
fn tone_lut(at: u32, v: f32) -> f32 {
    let x = clamp(v, 0.0, 1.0) * f32(TONE_LUT_LEN - 1u);
    let i = u32(floor(x));
    let j = min(i + 1u, TONE_LUT_LEN - 1u);
    let f = x - f32(i);
    return values[at + i] * (1.0 - f) + values[at + j] * f;
}

fn lab_curve(t: f32) -> f32 {
    if t > 216.0 / 24389.0 {
        // One Newton step on top of `pow`, which WGSL allows to be coarse.
        let y = pow(t, 1.0 / 3.0);
        return y - (y * y * y - t) / (3.0 * y * y);
    }
    return t / (108.0 / 841.0) + 4.0 / 29.0;
}

// L / 100, (a + 128) / 255 and (b + 128) / 255 of an sRGB colour (D50).
fn lab_from_rgb(c: vec3<f32>) -> vec3<f32> {
    let lin = decode3(c);
    let x = dot(vec3<f32>(0.436074, 0.385064, 0.143080), lin);
    let y = dot(vec3<f32>(0.222504, 0.716878, 0.060618), lin);
    let z = dot(vec3<f32>(0.013932, 0.097104, 0.714173), lin);
    let fx = lab_curve(x / 0.96422);
    let fy = lab_curve(y);
    let fz = lab_curve(z / 0.82521);
    return vec3<f32>(
        (116.0 * fy - 16.0) / 100.0,
        (500.0 * (fx - fy) + 128.0) / 255.0,
        (200.0 * (fy - fz) + 128.0) / 255.0,
    );
}

fn lab_curve_inverse(t: f32) -> f32 {
    if t > 6.0 / 29.0 {
        return t * t * t;
    }
    return (108.0 / 841.0) * (t - 4.0 / 29.0);
}

fn rgb_from_lab(n: vec3<f32>) -> vec3<f32> {
    let fy = (n.x * 100.0 + 16.0) / 116.0;
    let fx = fy + (n.y * 255.0 - 128.0) / 500.0;
    let fz = fy - (n.z * 255.0 - 128.0) / 200.0;
    let xyz = vec3<f32>(
        lab_curve_inverse(fx) * 0.96422,
        lab_curve_inverse(fy),
        lab_curve_inverse(fz) * 0.82521,
    );
    let lin = vec3<f32>(
        dot(vec3<f32>(3.133856, -1.616867, -0.490615), xyz),
        dot(vec3<f32>(-0.978768, 1.916142, 0.033454), xyz),
        dot(vec3<f32>(0.071945, -0.228991, 1.405243), xyz),
    );
    return encode3(clamp(lin, vec3<f32>(0.0), vec3<f32>(1.0)));
}

fn lab_tone(base: u32, c: vec3<f32>) -> vec3<f32> {
    let data = u32(values[base + 15u]);
    let n = lab_from_rgb(c);
    let o = vec3<f32>(
        tone_lut(data, n.x),
        tone_lut(data + TONE_LUT_LEN, n.y),
        tone_lut(data + 2u * TONE_LUT_LEN, n.z),
    );
    if all(o == n) {
        return c;
    }
    return clamp(c + rgb_from_lab(o) - rgb_from_lab(n), vec3<f32>(0.0), vec3<f32>(1.0));
}

// A CMYK transform at `at`: [nodes per axis, outputs, has curves, node values],
// the node values, then one curve per output. It is evaluated as
// `Transform::eval_fast` of the CPU reference does.
fn grid_node(at: u32, outputs: u32) -> vec4<f32> {
    var last = 0.0;
    if outputs == 4u {
        last = values[at + 3u];
    }
    return vec4<f32>(values[at], values[at + 1u], values[at + 2u], last);
}

fn grid_tetra(base: u32, s: vec3<u32>, r: vec3<f32>, outputs: u32) -> vec4<f32> {
    let c100 = base + s.x;
    let c010 = base + s.y;
    let c001 = base + s.z;
    let c110 = base + s.x + s.y;
    let c101 = base + s.x + s.z;
    let c011 = base + s.y + s.z;
    let c111 = base + s.x + s.y + s.z;
    var p1 = c001;
    var p2 = c011;
    var w = r.zyx;
    if r.x >= r.y {
        if r.y >= r.z {
            p1 = c100;
            p2 = c110;
            w = r.xyz;
        } else if r.x >= r.z {
            p1 = c100;
            p2 = c101;
            w = r.xzy;
        } else {
            p1 = c001;
            p2 = c101;
            w = r.zxy;
        }
    } else if r.x >= r.z {
        p1 = c010;
        p2 = c110;
        w = r.yxz;
    } else if r.y >= r.z {
        p1 = c010;
        p2 = c011;
        w = r.yzx;
    }
    let v0 = grid_node(base, outputs);
    let v1 = grid_node(p1, outputs);
    let v2 = grid_node(p2, outputs);
    let v3 = grid_node(c111, outputs);
    return v0 + (v1 - v0) * w.x + (v2 - v1) * w.y + (v3 - v2) * w.z;
}

fn grid_curve(at: u32, x: f32) -> f32 {
    let u = sqrt(sqrt(clamp(x, 0.0, 1.0))) * f32(TONE_LUT_LEN - 1u);
    let i = min(u32(u), TONE_LUT_LEN - 2u);
    let f = u - f32(i);
    return values[at + i] + (values[at + i + 1u] - values[at + i]) * f;
}

fn grid_output(at: u32, mid: vec4<f32>) -> vec4<f32> {
    if values[at + 2u] == 0.0 {
        return mid;
    }
    let curves = at + 4u + u32(values[at + 3u]);
    return vec4<f32>(
        grid_curve(curves, mid.x),
        grid_curve(curves + TONE_LUT_LEN, mid.y),
        grid_curve(curves + 2u * TONE_LUT_LEN, mid.z),
        mid.w,
    );
}

fn cmyk_from_rgb(at: u32, c: vec3<f32>) -> vec4<f32> {
    let n = u32(values[at]);
    let outputs = u32(values[at + 1u]);
    let p = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * f32(n - 1u);
    let i = min(vec3<u32>(p), vec3<u32>(n - 2u));
    let s = vec3<u32>(outputs * n * n, outputs * n, outputs);
    let base = at + 4u + i.x * s.x + i.y * s.y + i.z * s.z;
    return grid_output(at, grid_tetra(base, s, p - vec3<f32>(i), outputs));
}

fn rgb_from_cmyk(at: u32, ink: vec4<f32>) -> vec3<f32> {
    let n = u32(values[at]);
    let outputs = u32(values[at + 1u]);
    let p = clamp(ink, vec4<f32>(0.0), vec4<f32>(1.0)) * f32(n - 1u);
    let i = min(vec4<u32>(p), vec4<u32>(n - 2u));
    let r = p - vec4<f32>(i);
    let s = vec3<u32>(outputs * n * n, outputs * n, outputs);
    let s0 = s.x * n;
    let base = at + 4u + i.x * s0 + i.y * s.x + i.z * s.y + i.w * s.z;
    var mid = grid_tetra(base, s, r.yzw, outputs);
    if r.x > 0.0 {
        mid += (grid_tetra(base + s0, s, r.yzw, outputs) - mid) * r.x;
    }
    return grid_output(at, mid).rgb;
}

fn cmyk_tone(base: u32, c: vec3<f32>) -> vec3<f32> {
    let data = u32(values[base + 15u]);
    let from_rgb = data + 4u * TONE_LUT_LEN;
    let to_rgb = from_rgb + 4u + u32(values[from_rgb + 3u])
        + u32(values[from_rgb + 2u]) * u32(values[from_rgb + 1u]) * TONE_LUT_LEN;
    let ink = cmyk_from_rgb(from_rgb, c);
    let out = vec4<f32>(
        1.0 - tone_lut(data, 1.0 - ink.x),
        1.0 - tone_lut(data + TONE_LUT_LEN, 1.0 - ink.y),
        1.0 - tone_lut(data + 2u * TONE_LUT_LEN, 1.0 - ink.z),
        1.0 - tone_lut(data + 3u * TONE_LUT_LEN, 1.0 - ink.w),
    );
    if all(out == ink) {
        return c;
    }
    let change = rgb_from_cmyk(to_rgb, out) - rgb_from_cmyk(to_rgb, ink);
    return clamp(c + change, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn adjust(kind: u32, base: u32, c: vec3<f32>) -> vec3<f32> {
    switch kind {
        case 9u: {
            let q = floor(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * 255.0 + 0.5);
            let sum = 30.0 * q.r + 59.0 * q.g + 11.0 * q.b;
            return vec3<f32>(select(0.0, 1.0, sum > 100.0 * values[base + 1u] - 50.0));
        }
        case 10u: {
            let red = dot(value3(base + 2u), c) + values[base + 5u];
            if values[base + 1u] > 0.5 {
                return vec3<f32>(clamp(red, 0.0, 1.0));
            }
            let green = dot(value3(base + 6u), c) + values[base + 9u];
            let blue = dot(value3(base + 10u), c) + values[base + 13u];
            return clamp(vec3<f32>(red, green, blue), vec3<f32>(0.0), vec3<f32>(1.0));
        }
        case 11u: {
            var out = encode3(rows(base + 2u, decode3(c)));
            if values[base + 1u] > 0.5 {
                out = set_lum(out, luminosity(c));
            }
            return clamp(out, vec3<f32>(0.0), vec3<f32>(1.0));
        }
        case 12u: { return black_white(base, c); }
        case 13u: { return selective_color(base, c); }
        case 14u: { return gradient_map(base, c); }
        case 15u: { return color_lookup(base, c); }
        case 16u: { return hue_saturation(base, c); }
        case 17u: { return vibrance(base, c); }
        case 18u: { return lab_tone(base, c); }
        case 19u: { return cmyk_tone(base, c); }
        default: { return c; }
    }
}

fn point_op(base: u32, pixel: vec4<f32>, gid: vec2<u32>) -> vec4<f32> {
    let kind = u32(values[base]);
    let alpha = pixel.a;
    switch kind {
        case 1u: {
            let gray = 0.2126 * pixel.r + 0.7152 * pixel.g + 0.0722 * pixel.b;
            let amount = values[base + 1u];
            let mixed = pixel.rgb + (vec3<f32>(gray) - pixel.rgb) * amount;
            return vec4<f32>(round_half_up(mixed, alpha), alpha);
        }
        case 7u: {
            let factor = vignette_factor(base, gid);
            return vec4<f32>(round_half_up(pixel.rgb * factor, alpha), alpha);
        }
        case 8u: {
            return color_key(base, pixel);
        }
        default: {}
    }
    if alpha == 0.0 {
        return pixel;
    }
    if kind >= 9u {
        let out = adjust(kind, base, pixel.rgb / alpha);
        let bytes = floor(clamp(out, vec3<f32>(0.0), vec3<f32>(1.0)) * alpha + 0.5);
        return vec4<f32>(bytes, alpha);
    }
    // The remaining operations work on straight colour in 0..255.
    var c = (pixel.rgb / alpha) * 255.0;
    switch kind {
        case 2u: {
            let luma = luma601(c);
            let factor = values[base + 1u];
            c = clamp(vec3<f32>(luma) + (c - vec3<f32>(luma)) * factor,
                      vec3<f32>(0.0), vec3<f32>(255.0));
        }
        case 3u: {
            c = hue_rotate(pixel.rgb / alpha, values[base + 1u]) * 255.0;
        }
        case 4u: {
            let tint = vec3<f32>(values[base + 1u], values[base + 2u], values[base + 3u]);
            let amount = values[base + 4u];
            c = c * (1.0 - amount) + tint * amount;
        }
        case 5u: {
            let primary = vec3<f32>(values[base + 1u], values[base + 2u], values[base + 3u]);
            let secondary = vec3<f32>(values[base + 4u], values[base + 5u], values[base + 6u]);
            let luma = clamp(luma601(c) / 255.0, 0.0, 1.0);
            c = primary * (1.0 - luma) + secondary * luma;
        }
        case 6u: {
            let contrast = values[base + 1u];
            let saturation = values[base + 2u];
            let inverse_gamma = values[base + 3u];
            let tint = vec3<f32>(values[base + 4u], values[base + 5u], values[base + 6u]);
            let amount = values[base + 7u];
            // pow(0, y) is undefined in WGSL, so zero is handled on its own.
            let unit = clamp(c / 255.0, vec3<f32>(0.0), vec3<f32>(1.0));
            c = 255.0 * select(pow(unit, vec3<f32>(inverse_gamma)), vec3<f32>(0.0),
                               unit <= vec3<f32>(0.0));
            c = (c - vec3<f32>(128.0)) * contrast + vec3<f32>(128.0);
            let luma = luma601(c);
            c = vec3<f32>(luma) + (c - vec3<f32>(luma)) * saturation;
            c = c * (1.0 - amount) + tint * amount;
            c = clamp(c, vec3<f32>(0.0), vec3<f32>(255.0));
        }
        default: {}
    }
    return vec4<f32>(round_half_up((c / 255.0) * alpha, alpha), alpha);
}

@compute @workgroup_size(8, 8, 1)
fn cs_point_color(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let coord = vec2<i32>(gid.xy);
    var pixel = load_bytes(coord);
    let count = u32(values[0]);
    for (var i = 0u; i < count; i++) {
        pixel = point_op(1u + i * STRIDE, pixel, gid.xy);
    }
    store_bytes(coord, pixel);
}
"#;

/// The entry points of `photo.wgsl` by the kind of filter they run.
const PHOTO_ENTRIES: [(u16, &str); 37] = [
    (1, "cs_desaturate"),
    (2, "cs_offset"),
    (3, "cs_emboss"),
    (4, "cs_find_edges"),
    (5, "cs_twirl"),
    (6, "cs_pinch"),
    (7, "cs_spherize"),
    (8, "cs_ripple"),
    (9, "cs_polar"),
    (10, "cs_wave"),
    (11, "cs_fragment"),
    (12, "cs_deinterlace"),
    (13, "cs_ntsc"),
    (14, "cs_hsb_hsl"),
    (15, "cs_color_to_alpha"),
    (16, "cs_custom"),
    (17, "cs_shear"),
    (18, "cs_zigzag"),
    (19, "cs_add_noise"),
    (20, "cs_mezzotint"),
    (21, "cs_diffuse"),
    (22, "cs_trace_contour"),
    (23, "cs_pointillize"),
    (27, "cs_motion"),
    (30, "cs_tiles"),
    (31, "cs_wind"),
    (32, "cs_smart_blur"),
    (33, "cs_radial_blur"),
    (34, "cs_fibers"),
    (35, "cs_lens_flare"),
    (36, "cs_lighting"),
    (37, "cs_displace"),
    (38, "cs_spin_blur"),
    (39, "cs_path_blur"),
    (40, "cs_facet"),
    (41, "cs_color_halftone"),
    (44, "cs_copy"),
];

fn photo_entry(kind: f32) -> Option<usize> {
    PHOTO_ENTRIES
        .iter()
        .position(|&(entry, _)| f32::from(entry) == kind)
}

/// Whether `photo.wgsl` has an entry point for filters of `kind`.
pub(crate) fn has_photo_entry(kind: f32) -> bool {
    photo_entry(kind).is_some()
}

/// Holds the integer row sums of Shape Blur.
const SUMS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Uint;

/// The four bindings of a kernel pass, reading `source` and writing `target`.
fn two_pass_layout(
    device: &wgpu::Device,
    source: wgpu::TextureSampleType,
    target: wgpu::TextureFormat,
) -> wgpu::BindGroupLayout {
    let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty,
        count: None,
    };
    let buffer = |ty| wgpu::BindingType::Buffer {
        ty,
        has_dynamic_offset: false,
        min_binding_size: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("compute_shape_bgl"),
        entries: &[
            entry(
                0,
                wgpu::BindingType::Texture {
                    multisampled: false,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    sample_type: source,
                },
            ),
            entry(
                1,
                wgpu::BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format: target,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
            ),
            entry(2, buffer(wgpu::BufferBindingType::Uniform)),
            entry(
                3,
                buffer(wgpu::BufferBindingType::Storage { read_only: true }),
            ),
        ],
    })
}

/// Holds the row pass of a blur without losing precision.
const ROWS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;

/// The entry points that share the colour bind group layout.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ColorKernel {
    ChannelTable,
    PointColor,
    PhotoFilter,
    /// The two-pass blur of `separable.wgsl`.
    SeparableBlur,
    /// The two-pass Mosaic of `separable.wgsl`.
    Mosaic,
    /// Minimum and Maximum (`morphology.wgsl`).
    Morphology,
    /// The sharpening filters of `separable.wgsl`.
    Sharpen,
    /// Median, Dust & Scratches and Surface Blur (`histogram.wgsl`).
    Histogram,
    /// The two-pass Shape Blur (`shape_blur.wgsl`).
    ShapeBlur,
    /// Tilt-Shift, Iris Blur and Field Blur (`variable.wgsl`).
    VariableBlur,
    /// Relight (`relight.wgsl`).
    Relight,
    /// Reduce Noise (`reduce_noise.wgsl`).
    ReduceNoise,
    /// Crystallize (`crystallize.wgsl`).
    Crystallize,
    /// Extrude (`extrude.wgsl`).
    Extrude,
    /// Lens Blur (`lens_blur.wgsl`).
    LensBlur,
    /// Oil Paint (`oil_paint.wgsl`).
    OilPaint,
    /// The scene's Matte filter (`matte.wgsl`).
    Matte,
}

/// The settings and the blur of each level in the values of a variable blur,
/// or `None` if the values are not laid out as `variable.wgsl` expects.
pub(crate) fn variable_blur_levels(
    values: &[f32],
) -> Option<(&[f32], [&[f32]; VARIABLE_BLUR_LEVELS])> {
    let length = *values.get(1)? as usize;
    let settings = values.get(2..)?.get(..length)?;
    let mut rest = values.get(2 + length..)?;
    let mut levels: [&[f32]; VARIABLE_BLUR_LEVELS] = [&[]; VARIABLE_BLUR_LEVELS];
    for level in &mut levels {
        let reach = *rest.get(1)? as usize;
        let (blur, after) = rest.split_at_checked(reach.checked_mul(4)?.checked_add(5)?)?;
        *level = blur;
        rest = after;
    }
    rest.is_empty().then_some((settings, levels))
}

pub(crate) struct ColorPipelines {
    bind_group_layout: wgpu::BindGroupLayout,
    channel_table: wgpu::ComputePipeline,
    point_color: wgpu::ComputePipeline,
    photo_shader: wgpu::ShaderModule,
    photo_layout: wgpu::PipelineLayout,
    /// One pipeline for each of [`PHOTO_ENTRIES`], built when first used.
    photo: [std::sync::OnceLock<wgpu::ComputePipeline>; PHOTO_ENTRIES.len()],
    /// The layout of the first blur pass, which writes a float texture.
    rows_bind_group_layout: wgpu::BindGroupLayout,
    blur_rows: wgpu::ComputePipeline,
    blur_columns: wgpu::ComputePipeline,
    cell_rows: wgpu::ComputePipeline,
    cell_columns: wgpu::ComputePipeline,
    /// The layout of the pass that reads every level of the morphology texture.
    levels_bind_group_layout: wgpu::BindGroupLayout,
    straight: wgpu::ComputePipeline,
    widen: wgpu::ComputePipeline,
    extreme: wgpu::ComputePipeline,
    /// The layout of the sharpening pass, which also reads the layer.
    pub(crate) sharpen_bind_group_layout: wgpu::BindGroupLayout,
    sharpen: wgpu::ComputePipeline,
    histogram: wgpu::ComputePipeline,
    /// The layouts of the two passes of Shape Blur, whose row sums are integers.
    sums_bind_group_layout: wgpu::BindGroupLayout,
    gather_bind_group_layout: wgpu::BindGroupLayout,
    shape_sums: wgpu::ComputePipeline,
    shape_gather: wgpu::ComputePipeline,
    /// The layout of the pass that adds one level of a variable blur.
    pub(crate) level_bind_group_layout: wgpu::BindGroupLayout,
    variable_sharp: wgpu::ComputePipeline,
    variable_level: wgpu::ComputePipeline,
    variable_finish: wgpu::ComputePipeline,
    relight_rows: wgpu::ComputePipeline,
    relight_columns: wgpu::ComputePipeline,
    relight_shade: wgpu::ComputePipeline,
    reduce_noise: PlanePipelines,
    oil_paint: PlanePipelines,
    /// The layout of Crystallize, which sums into a buffer.
    crystallize_bind_group_layout: wgpu::BindGroupLayout,
    crystallize_sum: wgpu::ComputePipeline,
    crystallize_fill: wgpu::ComputePipeline,
    extrude_cells: wgpu::ComputePipeline,
    extrude_draw: wgpu::ComputePipeline,
    lens_sums: wgpu::ComputePipeline,
    lens_gather: wgpu::ComputePipeline,
    /// The passes of Matte, which share the layout of Crystallize.
    matte_border: wgpu::ComputePipeline,
    matte_apply: wgpu::ComputePipeline,
}

impl ColorPipelines {
    /// The pipeline of the filters of `kind`.
    fn photo(
        &self,
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
        kind: f32,
    ) -> Option<&wgpu::ComputePipeline> {
        let index = photo_entry(kind)?;
        let (_, entry_point) = PHOTO_ENTRIES.get(index)?;
        Some(self.photo.get(index)?.get_or_init(|| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&self.photo_layout),
                module: &self.photo_shader,
                entry_point,
                compilation_options: Default::default(),
                cache,
            })
        }))
    }

    pub(crate) fn new(device: &wgpu::Device, cache: Option<&wgpu::PipelineCache>) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_color_shader"),
            source: wgpu::ShaderSource::Wgsl(COLOR_WGSL.into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty,
            count: None,
        };
        let buffer = |ty| wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let texture = |view_dimension| wgpu::BindingType::Texture {
            multisampled: false,
            view_dimension,
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
        };
        let bind_group_layout_writing = |format, view_dimension, extra: bool| {
            let mut entries = vec![
                entry(0, texture(view_dimension)),
                entry(
                    1,
                    wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                ),
                entry(2, buffer(wgpu::BufferBindingType::Uniform)),
                entry(
                    3,
                    buffer(wgpu::BufferBindingType::Storage { read_only: true }),
                ),
            ];
            if extra {
                entries.push(entry(4, texture(wgpu::TextureViewDimension::D2)));
            }
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("compute_color_bgl"),
                entries: &entries,
            })
        };
        let flat = wgpu::TextureViewDimension::D2;
        let bind_group_layout = bind_group_layout_writing(RENDER_FORMAT, flat, false);
        let rows_bind_group_layout = bind_group_layout_writing(ROWS_FORMAT, flat, false);
        let levels_bind_group_layout =
            bind_group_layout_writing(RENDER_FORMAT, wgpu::TextureViewDimension::D2Array, false);
        let pipeline_layout = |bind_group_layout| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("compute_color_pipeline_layout"),
                bind_group_layouts: &[bind_group_layout],
                push_constant_ranges: &[],
            })
        };
        let layout = pipeline_layout(&bind_group_layout);
        let rows_layout = pipeline_layout(&rows_bind_group_layout);
        let levels_layout = pipeline_layout(&levels_bind_group_layout);
        let sharpen_bind_group_layout = bind_group_layout_writing(RENDER_FORMAT, flat, true);
        let sharpen_layout = pipeline_layout(&sharpen_bind_group_layout);
        let photo_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_photo_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("photo.wgsl").into()),
        });
        let blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_separable_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("separable.wgsl").into()),
        });
        let pipeline_with = |layout, module: &wgpu::ShaderModule, entry_point| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: Some(layout),
                module,
                entry_point,
                compilation_options: Default::default(),
                cache,
            })
        };
        let pipeline = |module, entry_point| pipeline_with(&layout, module, entry_point);
        let blur_rows = pipeline_with(&rows_layout, &blur_shader, "cs_rows");
        let blur_columns = pipeline(&blur_shader, "cs_columns");
        let cell_rows = pipeline_with(&rows_layout, &blur_shader, "cs_cell_rows");
        let cell_columns = pipeline(&blur_shader, "cs_cell_columns");
        let morphology_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_morphology_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("morphology.wgsl").into()),
        });
        let straight = pipeline(&morphology_shader, "cs_straight");
        let widen = pipeline(&morphology_shader, "cs_widen");
        let extreme = pipeline_with(&levels_layout, &morphology_shader, "cs_extreme");
        let sharpen = pipeline_with(&sharpen_layout, &blur_shader, "cs_sharpen");
        let histogram_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_histogram_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("histogram.wgsl").into()),
        });
        let histogram = pipeline(&histogram_shader, "cs_histogram");
        let float = wgpu::TextureSampleType::Float { filterable: false };
        let uint = wgpu::TextureSampleType::Uint;
        let sums_bind_group_layout = two_pass_layout(device, float, SUMS_FORMAT);
        let gather_bind_group_layout = two_pass_layout(device, uint, RENDER_FORMAT);
        let shape_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_shape_blur_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shape_blur.wgsl").into()),
        });
        let sums_layout = pipeline_layout(&sums_bind_group_layout);
        let gather_layout = pipeline_layout(&gather_bind_group_layout);
        let shape_sums = pipeline_with(&sums_layout, &shape_shader, "cs_sums");
        let shape_gather = pipeline_with(&gather_layout, &shape_shader, "cs_gather");
        let level_bind_group_layout = bind_group_layout_writing(ROWS_FORMAT, flat, true);
        let variable_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_variable_blur_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("variable.wgsl").into()),
        });
        let variable_sharp = pipeline_with(&rows_layout, &variable_shader, "cs_sharp");
        let level_layout = pipeline_layout(&level_bind_group_layout);
        let variable_level = pipeline_with(&level_layout, &variable_shader, "cs_level");
        let variable_finish = pipeline(&variable_shader, "cs_finish");
        let relight_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_relight_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("relight.wgsl").into()),
        });
        let relight_rows = pipeline_with(&rows_layout, &relight_shader, "cs_rows");
        let relight_columns = pipeline_with(&rows_layout, &relight_shader, "cs_columns");
        let relight_shade = pipeline_with(&sharpen_layout, &relight_shader, "cs_shade");
        let reduce_noise = reduce_noise::pipelines(device, cache, &level_layout, &sharpen_layout);
        let oil_paint = oil_paint::pipelines(device, cache, &level_layout, &sharpen_layout);
        let crystallize_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("compute_crystallize_bgl"),
                entries: &[
                    entry(0, texture(flat)),
                    entry(
                        1,
                        wgpu::BindingType::StorageTexture {
                            access: wgpu::StorageTextureAccess::WriteOnly,
                            format: RENDER_FORMAT,
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                    ),
                    entry(2, buffer(wgpu::BufferBindingType::Uniform)),
                    entry(
                        3,
                        buffer(wgpu::BufferBindingType::Storage { read_only: true }),
                    ),
                    entry(
                        4,
                        buffer(wgpu::BufferBindingType::Storage { read_only: false }),
                    ),
                ],
            });
        let crystallize_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_crystallize_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("crystallize.wgsl").into()),
        });
        let crystallize_layout = pipeline_layout(&crystallize_bind_group_layout);
        let crystallize_sum = pipeline_with(&crystallize_layout, &crystallize_shader, "cs_sum");
        let crystallize_fill = pipeline_with(&crystallize_layout, &crystallize_shader, "cs_fill");
        let extrude_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_extrude_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("extrude.wgsl").into()),
        });
        let extrude_cells = pipeline_with(&rows_layout, &extrude_shader, "cs_cells");
        let extrude_draw = pipeline_with(&sharpen_layout, &extrude_shader, "cs_draw");
        let lens_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_lens_blur_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("lens_blur.wgsl").into()),
        });
        let lens_sums = pipeline_with(&sums_layout, &lens_shader, "cs_sums");
        let lens_gather = pipeline_with(&gather_layout, &lens_shader, "cs_gather");
        let matte_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rust_motion_matte_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("matte.wgsl").into()),
        });
        let matte_border = pipeline_with(&crystallize_layout, &matte_shader, "cs_border");
        let matte_apply = pipeline_with(&crystallize_layout, &matte_shader, "cs_apply");
        let channel_table = pipeline(&shader, "cs_channel_table");
        let point_color = pipeline(&shader, "cs_point_color");
        let photo_layout = pipeline_layout(&bind_group_layout);
        Self {
            bind_group_layout,
            channel_table,
            point_color,
            photo_shader,
            photo_layout,
            photo: std::array::from_fn(|_| std::sync::OnceLock::new()),
            rows_bind_group_layout,
            blur_rows,
            blur_columns,
            cell_rows,
            cell_columns,
            levels_bind_group_layout,
            straight,
            widen,
            extreme,
            sharpen_bind_group_layout,
            sharpen,
            histogram,
            sums_bind_group_layout,
            gather_bind_group_layout,
            shape_sums,
            shape_gather,
            level_bind_group_layout,
            variable_sharp,
            variable_level,
            variable_finish,
            relight_rows,
            relight_columns,
            relight_shade,
            reduce_noise,
            oil_paint,
            crystallize_bind_group_layout,
            crystallize_sum,
            crystallize_fill,
            matte_border,
            matte_apply,
            extrude_cells,
            extrude_draw,
            lens_sums,
            lens_gather,
        }
    }
}

impl WgpuBackend {
    /// Run one of the colour kernels on a whole layer.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_color_compute(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        kernel: ColorKernel,
        values: &[f32],
    ) {
        let pipelines = self
            .ctx
            .compute
            .color(&self.ctx.device, self.ctx.pipeline_cache());
        let size = [width, height, 0, 0];
        let buffer = |label, contents: &[u8], usage| {
            self.ctx
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents,
                    usage,
                })
        };
        let uniforms = buffer(
            "compute_color_uniforms",
            bytemuck_cast(&[size]),
            wgpu::BufferUsages::UNIFORM,
        );
        let storage = buffer(
            "compute_color_values",
            bytemuck_cast(values),
            wgpu::BufferUsages::STORAGE,
        );
        let device = &self.ctx.device;
        let mut dispatch_groups = |pipeline, bind_group: wgpu::BindGroup, groups: [u32; 2]| {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("compute_color"),
                timestamp_writes: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(groups[0], groups[1], 1);
        };
        let squares = [width.div_ceil(8), height.div_ceil(8)];
        let pipeline = match kernel {
            ColorKernel::ChannelTable => &pipelines.channel_table,
            ColorKernel::PointColor => &pipelines.point_color,
            ColorKernel::PhotoFilter => {
                let kind = values.first().copied().unwrap_or(0.0);
                // The executor refuses kinds without an entry point.
                let Some(pipeline) =
                    pipelines.photo(&self.ctx.device, self.ctx.pipeline_cache(), kind)
                else {
                    return;
                };
                pipeline
            }
            ColorKernel::Histogram => {
                // One invocation per row.
                dispatch_groups(
                    &pipelines.histogram,
                    bind_group_for(
                        device,
                        &pipelines.bind_group_layout,
                        src_view,
                        dst_view,
                        &uniforms,
                        &storage,
                        None,
                    ),
                    [height.div_ceil(16), 1],
                );
                return;
            }
            ColorKernel::SeparableBlur | ColorKernel::Mosaic | ColorKernel::Sharpen => {
                let (first, second) = match kernel {
                    ColorKernel::Mosaic => (&pipelines.cell_rows, &pipelines.cell_columns),
                    ColorKernel::Sharpen => (&pipelines.blur_rows, &pipelines.sharpen),
                    _ => (&pipelines.blur_rows, &pipelines.blur_columns),
                };
                let rows = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("compute_blur_rows"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: ROWS_FORMAT,
                    usage: wgpu::TextureUsages::STORAGE_BINDING
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let rows = rows.create_view(&wgpu::TextureViewDescriptor::default());
                dispatch_groups(
                    first,
                    bind_group_for(
                        device,
                        &pipelines.rows_bind_group_layout,
                        src_view,
                        &rows,
                        &uniforms,
                        &storage,
                        None,
                    ),
                    squares,
                );
                let (layout, original) = match kernel {
                    ColorKernel::Sharpen => (&pipelines.sharpen_bind_group_layout, Some(src_view)),
                    _ => (&pipelines.bind_group_layout, None),
                };
                dispatch_groups(
                    second,
                    bind_group_for(
                        device, layout, &rows, dst_view, &uniforms, &storage, original,
                    ),
                    squares,
                );
                return;
            }
            ColorKernel::VariableBlur => {
                // The executor refuses values that are not laid out.
                let Some((settings, levels)) = variable_blur_levels(values) else {
                    return;
                };
                let float_texture = |label| {
                    self.ctx
                        .device
                        .create_texture(&wgpu::TextureDescriptor {
                            label: Some(label),
                            size: wgpu::Extent3d {
                                width,
                                height,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: ROWS_FORMAT,
                            usage: wgpu::TextureUsages::STORAGE_BINDING
                                | wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        })
                        .create_view(&wgpu::TextureViewDescriptor::default())
                };
                let rows = float_texture("compute_variable_rows");
                let mut sum = float_texture("compute_variable_sum");
                let mut next = float_texture("compute_variable_next");
                // The blur of a level, its number and the settings.
                let level_values = |blur: &[f32], level: usize| {
                    let mut all = blur.to_vec();
                    all.push(level as f32);
                    all.extend_from_slice(settings);
                    buffer(
                        "compute_variable_values",
                        bytemuck_cast(&all),
                        wgpu::BufferUsages::STORAGE,
                    )
                };
                let sharp = level_values(&[SEPARABLE_BLUR_KIND, 0.0, 1.0, 0.0, 1.0], 0);
                dispatch_groups(
                    &pipelines.variable_sharp,
                    bind_group_for(
                        device,
                        &pipelines.rows_bind_group_layout,
                        src_view,
                        &sum,
                        &uniforms,
                        &sharp,
                        None,
                    ),
                    squares,
                );
                for (level, blur) in (1..).zip(levels) {
                    let values = level_values(blur, level);
                    dispatch_groups(
                        &pipelines.blur_rows,
                        bind_group_for(
                            device,
                            &pipelines.rows_bind_group_layout,
                            src_view,
                            &rows,
                            &uniforms,
                            &values,
                            None,
                        ),
                        squares,
                    );
                    dispatch_groups(
                        &pipelines.variable_level,
                        bind_group_for(
                            device,
                            &pipelines.level_bind_group_layout,
                            &rows,
                            &next,
                            &uniforms,
                            &values,
                            Some(&sum),
                        ),
                        squares,
                    );
                    std::mem::swap(&mut sum, &mut next);
                }
                dispatch_groups(
                    &pipelines.variable_finish,
                    bind_group_for(
                        device,
                        &pipelines.bind_group_layout,
                        &sum,
                        dst_view,
                        &uniforms,
                        &storage,
                        None,
                    ),
                    squares,
                );
                return;
            }
            ColorKernel::Extrude => {
                let side = values.get(1).copied().unwrap_or(2.0).max(1.0) as u32;
                let [columns, rows] = [width.div_ceil(side), height.div_ceil(side)];
                let storage = buffer(
                    "compute_extrude_values",
                    bytemuck_cast(&extrude_values(values, width, height)),
                    wgpu::BufferUsages::STORAGE,
                );
                let cells = self
                    .ctx
                    .device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("compute_extrude_cells"),
                        size: wgpu::Extent3d {
                            width: columns,
                            // The colours of the cells, then their blocks.
                            height: 2 * rows,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: ROWS_FORMAT,
                        usage: wgpu::TextureUsages::STORAGE_BINDING
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&wgpu::TextureViewDescriptor::default());
                dispatch_groups(
                    &pipelines.extrude_cells,
                    bind_group_for(
                        device,
                        &pipelines.rows_bind_group_layout,
                        src_view,
                        &cells,
                        &uniforms,
                        &storage,
                        None,
                    ),
                    [columns.div_ceil(8), rows.div_ceil(8)],
                );
                dispatch_groups(
                    &pipelines.extrude_draw,
                    bind_group_for(
                        device,
                        &pipelines.sharpen_bind_group_layout,
                        src_view,
                        dst_view,
                        &uniforms,
                        &storage,
                        Some(&cells),
                    ),
                    squares,
                );
                return;
            }
            ColorKernel::Crystallize | ColorKernel::Matte => {
                let matte = matches!(kernel, ColorKernel::Matte);
                // Matte sums three channels of the border; Crystallize nine
                // words for each cell at the edges.
                let (values, words) = if matte {
                    (values.to_vec(), 3)
                } else {
                    let (values, cells) = crystallize_values(values, width, height);
                    (values, u64::from(cells) * 9)
                };
                let storage = buffer(
                    "compute_crystallize_values",
                    bytemuck_cast(&values),
                    wgpu::BufferUsages::STORAGE,
                );
                // The sums start at zero.
                let sums = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("compute_crystallize_sums"),
                    size: words * 4,
                    usage: wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                });
                let bind_group = || {
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("compute_crystallize_bg"),
                        layout: &pipelines.crystallize_bind_group_layout,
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
                                resource: uniforms.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: storage.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: sums.as_entire_binding(),
                            },
                        ],
                    })
                };
                if matte {
                    let longest = width.max(height).div_ceil(64);
                    dispatch_groups(&pipelines.matte_border, bind_group(), [longest, 1]);
                    dispatch_groups(&pipelines.matte_apply, bind_group(), squares);
                } else {
                    for pipeline in [&pipelines.crystallize_sum, &pipelines.crystallize_fill] {
                        dispatch_groups(pipeline, bind_group(), squares);
                    }
                }
                return;
            }
            ColorKernel::OilPaint => {
                oil_paint::encode(
                    device,
                    encoder,
                    pipelines,
                    &pipelines.oil_paint,
                    src_view,
                    dst_view,
                    [width, height],
                    values,
                );
                return;
            }
            ColorKernel::ReduceNoise => {
                reduce_noise::encode(
                    device,
                    encoder,
                    pipelines,
                    &pipelines.reduce_noise,
                    src_view,
                    dst_view,
                    [width, height],
                    values,
                );
                return;
            }
            ColorKernel::Relight => {
                let values = relight_values(values, width, height);
                let step = values
                    .get(values.len().saturating_sub(9))
                    .copied()
                    .unwrap_or(0.0) as u32;
                // A canvas at the limit of texture sizes gets a narrower margin.
                let limit = device.limits().max_texture_dimension_2d;
                let margin = step.min(limit.saturating_sub(width.max(height)) / 2);
                let [wide, tall] = [width + 2 * margin, height + 2 * margin];
                let float_texture = |label, height| {
                    self.ctx
                        .device
                        .create_texture(&wgpu::TextureDescriptor {
                            label: Some(label),
                            size: wgpu::Extent3d {
                                width: wide,
                                height,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: ROWS_FORMAT,
                            usage: wgpu::TextureUsages::STORAGE_BINDING
                                | wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        })
                        .create_view(&wgpu::TextureViewDescriptor::default())
                };
                let rows = float_texture("compute_relight_rows", height);
                let field = float_texture("compute_relight_field", tall);
                let storage = buffer(
                    "compute_relight_values",
                    bytemuck_cast(&values),
                    wgpu::BufferUsages::STORAGE,
                );
                let bind = |layout, src, dst, extra| {
                    bind_group_for(device, layout, src, dst, &uniforms, &storage, extra)
                };
                dispatch_groups(
                    &pipelines.relight_rows,
                    bind(&pipelines.rows_bind_group_layout, src_view, &rows, None),
                    [wide.div_ceil(8), height.div_ceil(8)],
                );
                dispatch_groups(
                    &pipelines.relight_columns,
                    bind(&pipelines.rows_bind_group_layout, &rows, &field, None),
                    [wide.div_ceil(8), tall.div_ceil(8)],
                );
                dispatch_groups(
                    &pipelines.relight_shade,
                    bind(
                        &pipelines.sharpen_bind_group_layout,
                        &field,
                        dst_view,
                        Some(src_view),
                    ),
                    squares,
                );
                return;
            }
            // Both sum the rows first, then gather the rows of a kernel.
            ColorKernel::ShapeBlur | ColorKernel::LensBlur => {
                let (first, second) = match kernel {
                    ColorKernel::LensBlur => (&pipelines.lens_sums, &pipelines.lens_gather),
                    _ => (&pipelines.shape_sums, &pipelines.shape_gather),
                };
                let sums = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("compute_shape_sums"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: SUMS_FORMAT,
                    usage: wgpu::TextureUsages::STORAGE_BINDING
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let sums = sums.create_view(&wgpu::TextureViewDescriptor::default());
                let bind = |layout, src, dst| {
                    bind_group_for(device, layout, src, dst, &uniforms, &storage, None)
                };
                // One invocation per row.
                dispatch_groups(
                    first,
                    bind(&pipelines.sums_bind_group_layout, src_view, &sums),
                    [height.div_ceil(16), 1],
                );
                dispatch_groups(
                    second,
                    bind(&pipelines.gather_bind_group_layout, &sums, dst_view),
                    squares,
                );
                return;
            }
            ColorKernel::Morphology => {
                // The widest window, which the canvas cuts off.
                let reach = values.get(2).copied().unwrap_or(0.0) as u32;
                let widest = values.iter().skip(3).fold(0.0f32, |a, b| a.max(*b)) as u32;
                debug_assert!(values.len() == reach as usize + 4);
                let window = widest.saturating_mul(2).saturating_add(1).min(width);
                let levels = window.max(1).ilog2() + 1;
                let texture = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("compute_morphology_levels"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: levels,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: RENDER_FORMAT,
                    usage: wgpu::TextureUsages::STORAGE_BINDING
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let level = |index| {
                    texture.create_view(&wgpu::TextureViewDescriptor {
                        dimension: Some(wgpu::TextureViewDimension::D2),
                        base_array_layer: index,
                        array_layer_count: Some(1),
                        ..Default::default()
                    })
                };
                let layout = &pipelines.bind_group_layout;
                dispatch_groups(
                    &pipelines.straight,
                    bind_group_for(
                        device,
                        layout,
                        src_view,
                        &level(0),
                        &uniforms,
                        &storage,
                        None,
                    ),
                    squares,
                );
                for index in 1..levels {
                    let step = buffer(
                        "compute_morphology_step",
                        bytemuck_cast(&[[width, height, 1 << (index - 1), 0]]),
                        wgpu::BufferUsages::UNIFORM,
                    );
                    dispatch_groups(
                        &pipelines.widen,
                        bind_group_for(
                            device,
                            layout,
                            &level(index - 1),
                            &level(index),
                            &step,
                            &storage,
                            None,
                        ),
                        squares,
                    );
                }
                let all = texture.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2Array),
                    ..Default::default()
                });
                dispatch_groups(
                    &pipelines.extreme,
                    bind_group_for(
                        device,
                        &pipelines.levels_bind_group_layout,
                        &all,
                        dst_view,
                        &uniforms,
                        &storage,
                        None,
                    ),
                    squares,
                );
                return;
            }
        };
        dispatch_groups(
            pipeline,
            bind_group_for(
                device,
                &pipelines.bind_group_layout,
                src_view,
                dst_view,
                &uniforms,
                &storage,
                None,
            ),
            squares,
        );
    }
}

/// The bindings of a colour or filter kernel: four, and a second texture for
/// the sharpening pass.
pub(crate) fn bind_group_for(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    src: &wgpu::TextureView,
    dst: &wgpu::TextureView,
    size: &wgpu::Buffer,
    values: &wgpu::Buffer,
    extra: Option<&wgpu::TextureView>,
) -> wgpu::BindGroup {
    let mut entries = vec![
        wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(src),
        },
        wgpu::BindGroupEntry {
            binding: 1,
            resource: wgpu::BindingResource::TextureView(dst),
        },
        wgpu::BindGroupEntry {
            binding: 2,
            resource: size.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 3,
            resource: values.as_entire_binding(),
        },
    ];
    if let Some(view) = extra {
        entries.push(wgpu::BindGroupEntry {
            binding: 4,
            resource: wgpu::BindingResource::TextureView(view),
        });
    }
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("compute_color_bg"),
        layout,
        entries: &entries,
    })
}
