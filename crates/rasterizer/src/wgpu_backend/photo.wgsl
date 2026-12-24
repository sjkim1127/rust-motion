// Photoshop-style filters (see `render_ir::photo_ops`). They mirror
// `rust_motion_algo` as `tiny_skia_backend::apply_photo_filter` runs it: on
// straight-alpha copies of the layer's 8-bit pixels, with the canvas as the
// reference bounds.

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

const TAU: f32 = 6.2831855;
const PI: f32 = 3.1415927;
const EDGE_TRANSPARENT: u32 = 0u;
const EDGE_REPEAT: u32 = 1u;
const EDGE_WRAP: u32 = 2u;

fn canvas() -> vec2<i32> {
    return vec2<i32>(i32(size.width), i32(size.height));
}

// The straight-colour pixel at `p`, which must be inside the canvas.
fn texel(p: vec2<i32>) -> vec4<f32> {
    let bytes = floor(textureLoad(src_tex, p, 0) * 255.0 + 0.5);
    if bytes.a == 255.0 {
        return bytes / 255.0;
    }
    if bytes.a == 0.0 {
        return vec4<f32>(0.0);
    }
    let straight = min(floor(bytes.rgb * (255.0 / bytes.a) + 0.5), vec3<f32>(255.0));
    return vec4<f32>(straight, bytes.a) / 255.0;
}

fn clamped(p: vec2<i32>) -> vec4<f32> {
    return texel(clamp(p, vec2<i32>(0), canvas() - 1));
}

fn edged(p: vec2<i32>, edge: u32) -> vec4<f32> {
    let limit = canvas();
    if all(p >= vec2<i32>(0)) && all(p < limit) {
        return texel(p);
    }
    if edge == EDGE_REPEAT {
        return clamped(p);
    }
    if edge == EDGE_WRAP {
        return texel(((p % limit) + limit) % limit);
    }
    return vec4<f32>(0.0);
}

// Bilinear sample, weighted by alpha, of the pixel centres around `p`.
fn bilinear(p: vec2<f32>, edge: u32) -> vec4<f32> {
    let f = p - vec2<f32>(0.5);
    let base = floor(f);
    let t = f - base;
    let origin = vec2<i32>(base);
    var color = vec3<f32>(0.0);
    var alpha = 0.0;
    for (var i = 0u; i < 4u; i++) {
        let step = vec2<i32>(i32(i & 1u), i32(i >> 1u));
        let w = select(vec2<f32>(1.0) - t, t, step == vec2<i32>(1));
        let weight = w.x * w.y;
        if weight <= 0.0 {
            continue;
        }
        let sample = edged(origin + step, edge);
        color += sample.rgb * sample.a * weight;
        alpha += sample.a * weight;
    }
    if alpha > 0.0 {
        color /= alpha;
    }
    return vec4<f32>(color, alpha);
}

fn luma(c: vec3<f32>) -> f32 {
    return 0.299 * c.r + 0.587 * c.g + 0.114 * c.b;
}

fn twirl(p: vec2<f32>, half: vec2<f32>) -> vec2<f32> {
    let radius = min(half.x, half.y);
    let d = p - half;
    let r = length(d);
    if r >= radius || radius <= 0.0 {
        return p;
    }
    let angle = values[1] * (1.0 - r / radius);
    let s = sin(angle);
    let c = cos(angle);
    return half + vec2<f32>(d.x * c - d.y * s, d.x * s + d.y * c);
}

fn pinch(p: vec2<f32>, half: vec2<f32>) -> vec2<f32> {
    let radius = min(half.x, half.y);
    let d = p - half;
    let r = length(d);
    if r >= radius || r <= 0.0 {
        return p;
    }
    let scaled = radius * pow(r / radius, 1.0 - values[1] * 0.5);
    return half + d * scaled / r;
}

fn sphere(rn: f32, amount: f32) -> f32 {
    var target_radius = sin(rn * PI / 2.0);
    if amount >= 0.0 {
        target_radius = asin(rn) * 2.0 / PI;
    }
    return rn + abs(amount) * (target_radius - rn);
}

fn spherize(p: vec2<f32>, half: vec2<f32>) -> vec2<f32> {
    let amount = values[1];
    let mode = u32(values[2]);
    let d = p - half;
    if mode == 0u {
        let radius = min(half.x, half.y);
        let r = length(d);
        if r >= radius || r <= 0.0 {
            return p;
        }
        return half + d * (radius * sphere(r / radius, amount)) / r;
    }
    if mode == 1u {
        if abs(d.x) >= half.x {
            return p;
        }
        return vec2<f32>(half.x + sign(d.x) * half.x * sphere(abs(d.x) / half.x, amount), p.y);
    }
    if abs(d.y) >= half.y {
        return p;
    }
    return vec2<f32>(p.x, half.y + sign(d.y) * half.y * sphere(abs(d.y) / half.y, amount));
}

fn ripple(p: vec2<f32>) -> vec2<f32> {
    let amplitude = values[1];
    let len = values[2];
    return p + amplitude * vec2<f32>(sin(TAU * p.y / len), sin(TAU * p.x / len));
}

fn polar(p: vec2<f32>, half: vec2<f32>) -> vec2<f32> {
    let extent = half * 2.0;
    let radius_max = min(extent.x, extent.y) / 2.0;
    let q = p - vec2<f32>(0.5);
    var s: vec2<f32>;
    if values[1] < 0.5 {
        let d = q - half;
        // WGSL's `atan2` is not reliable when an argument is zero, and the CPU's
        // `atan2(-0.0, y)` puts the seam above the centre at a full turn (the
        // source's right edge). Both axes are therefore spelled out.
        var theta: f32;
        if d.x == 0.0 {
            theta = select(PI, TAU, d.y < 0.0);
        } else if d.y == 0.0 {
            theta = select(PI * 1.5, PI * 0.5, d.x < 0.0);
        } else {
            theta = atan2(-d.x, -d.y);
            if theta <= 0.0 {
                theta += TAU;
            }
        }
        s = vec2<f32>(theta / TAU * extent.x, length(d) / radius_max * extent.y);
    } else {
        let theta = (q.x + 1.0) / extent.x * TAU;
        let r = q.y / extent.y * radius_max;
        s = half - r * vec2<f32>(sin(theta), cos(theta));
    }
    return s + vec2<f32>(0.5);
}

fn wave_shape(kind: u32, phase: f32) -> f32 {
    if kind == 0u {
        return sin(phase);
    }
    let p = (phase - floor(phase / TAU) * TAU) / TAU;
    if kind == 1u {
        return 1.0 - 4.0 * abs(p - 0.5);
    }
    return select(-1.0, 1.0, p < 0.5);
}

fn wave(p: vec2<f32>) -> vec2<f32> {
    let count = u32(values[1]);
    let kind = u32(values[2]);
    var d = vec2<f32>(0.0);
    for (var i = 0u; i < count; i++) {
        let at = 4u + i * 4u;
        let len = values[at];
        let amplitude = values[at + 1u];
        d.x += amplitude * wave_shape(kind, TAU * p.y / len + values[at + 2u]);
        d.y += amplitude * wave_shape(kind, TAU * p.x / len + values[at + 3u]);
    }
    return p + d / f32(count);
}

fn offset(p: vec2<i32>) -> vec4<f32> {
    let shift = vec2<i32>(i32(values[1]), i32(values[2]));
    return edged(p - shift, u32(values[3]));
}

fn emboss(p: vec2<i32>) -> vec4<f32> {
    let step = vec2<i32>(i32(values[1]), i32(values[2]));
    let difference = luma(clamped(p + step).rgb) - luma(clamped(p - step).rgb);
    let gray = clamp(0.5 + values[3] * difference, 0.0, 1.0);
    return vec4<f32>(vec3<f32>(gray), texel(p).a);
}

fn find_edges(p: vec2<i32>) -> vec4<f32> {
    let nw = clamped(p + vec2<i32>(-1, -1)).rgb;
    let n = clamped(p + vec2<i32>(0, -1)).rgb;
    let ne = clamped(p + vec2<i32>(1, -1)).rgb;
    let w = clamped(p + vec2<i32>(-1, 0)).rgb;
    let e = clamped(p + vec2<i32>(1, 0)).rgb;
    let sw = clamped(p + vec2<i32>(-1, 1)).rgb;
    let s = clamped(p + vec2<i32>(0, 1)).rgb;
    let se = clamped(p + vec2<i32>(1, 1)).rgb;
    let gx = (ne + 2.0 * e + se) - (nw + 2.0 * w + sw);
    let gy = (sw + 2.0 * s + se) - (nw + 2.0 * n + ne);
    let edge = clamp(sqrt(gx * gx + gy * gy), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(vec3<f32>(1.0) - edge, texel(p).a);
}

fn filtered(p: vec2<i32>) -> vec4<f32> {
    let centre = vec2<f32>(p) + vec2<f32>(0.5);
    let half = vec2<f32>(canvas()) / 2.0;
    switch u32(values[0]) {
        case 1u: {
            let pixel = texel(p);
            return vec4<f32>(vec3<f32>(luma(pixel.rgb)), pixel.a);
        }
        case 2u: { return offset(p); }
        case 3u: { return emboss(p); }
        case 4u: { return find_edges(p); }
        case 5u: { return bilinear(twirl(centre, half), EDGE_REPEAT); }
        case 6u: { return bilinear(pinch(centre, half), EDGE_REPEAT); }
        case 7u: { return bilinear(spherize(centre, half), EDGE_REPEAT); }
        case 8u: { return bilinear(ripple(centre), EDGE_REPEAT); }
        case 9u: { return bilinear(polar(centre, half), EDGE_REPEAT); }
        case 10u: { return bilinear(wave(centre), u32(values[3])); }
        default: { return texel(p); }
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_photo(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    // Quantize the straight result like the CPU surface, then premultiply in integers.
    let q = vec4<u32>(floor(clamp(filtered(p), vec4<f32>(0.0), vec4<f32>(1.0)) * 255.0 + 0.5));
    let rgb = (q.rgb * q.a + vec3<u32>(127u)) / 255u;
    textureStore(dst_tex, p, vec4<f32>(vec3<f32>(rgb), f32(q.a)) / 255.0);
}
