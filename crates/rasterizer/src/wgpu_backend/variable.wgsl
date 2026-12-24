// Tilt-Shift, Iris Blur and Field Blur (see `render_ir::photo_ops`): every
// pixel takes a blur of its own strength, mixed from a few levels of blur as
// `rust_motion_algo` mixes them. The levels are summed into a float texture,
// one level at a time; the rows pass of `separable.wgsl` blurs each one along
// x first.
//
// `values` is the blur of the level as the rows pass reads it, then the level's
// number, then the settings `[shape, largest sigma, pin count, pins...]`.

struct Size {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
};

// The layer, the rows of a level, or the sum of the levels.
@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var sum_out: texture_storage_2d<rgba32float, write>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> size: Size;
@group(0) @binding(3) var<storage, read> values: array<f32>;
// The sum of the levels before this one.
@group(0) @binding(4) var sum_tex: texture_2d<f32>;

const LEVELS: u32 = 6u;

// Where the level's number is: after the `4 * reach + 5` values of the blur.
fn level_at() -> u32 {
    return 4u * u32(values[1]) + 5u;
}

fn largest_sigma() -> f32 {
    return values[level_at() + 2u];
}

fn level_sigma(level: u32) -> f32 {
    if level == 0u {
        return 0.0;
    }
    return largest_sigma() / f32(1u << (LEVELS - level));
}

fn smooth_between(e0: f32, e1: f32, x: f32) -> f32 {
    if e1 <= e0 {
        return select(0.0, 1.0, x >= e1);
    }
    let t = clamp((x - e0) / (e1 - e0), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

// The blur strength of the pixel whose centre is `p`.
fn sigma_at(p: vec2<f32>) -> f32 {
    let at = level_at() + 1u;
    let shape = u32(values[at]);
    let largest = values[at + 1u];
    let count = u32(values[at + 2u]);
    let pins = at + 3u;
    let extent = vec2<f32>(f32(size.width), f32(size.height));
    let short_side = max(min(extent.x, extent.y), 1.0);
    var sigma = 0.0;
    if shape == 0u {
        let centre = vec2<f32>(values[pins], values[pins + 1u]) * extent;
        let normal = vec2<f32>(values[pins + 2u], values[pins + 3u]);
        let distance_to_band = abs(dot(p - centre, normal)) / short_side;
        sigma = largest * smooth_between(values[pins + 4u], values[pins + 5u], distance_to_band);
    } else if shape == 1u {
        // The weakest of the pins.
        sigma = 3.4e38;
        for (var i = 0u; i < count; i++) {
            let pin = pins + 9u * i;
            let d = p - vec2<f32>(values[pin], values[pin + 1u]) * extent;
            let s = values[pin + 4u];
            let c = values[pin + 5u];
            let u = (d.x * c + d.y * s) / (values[pin + 2u] * short_side);
            let v = (-d.x * s + d.y * c) / (values[pin + 3u] * short_side);
            let exponent = values[pin + 6u];
            // Beyond the ellipse's box the blur is at its full strength.
            var falloff = 1.0;
            if abs(u) < 1.0 && abs(v) < 1.0 {
                var e: f32;
                if abs(exponent - 2.0) < 1e-3 {
                    e = sqrt(u * u + v * v);
                } else {
                    let powered = pow(abs(u), exponent) + pow(abs(v), exponent);
                    e = select(0.0, pow(powered, 1.0 / exponent), powered > 0.0);
                }
                falloff = smooth_between(values[pin + 7u], 1.0, e);
            }
            sigma = min(sigma, values[pin + 8u] * falloff);
        }
    } else {
        var total = 0.0;
        var weighted = 0.0;
        for (var i = 0u; i < count; i++) {
            let pin = pins + 3u * i;
            let d = p - vec2<f32>(values[pin], values[pin + 1u]) * extent;
            let w = 1.0 / (dot(d, d) + 1.0);
            total += w;
            weighted += w * values[pin + 2u];
        }
        sigma = weighted / total;
    }
    return clamp(sigma, 0.0, largest);
}

// The share of level `level` in a pixel of blur strength `s`: the levels on
// either side of `s` share it in proportion.
fn share(level: u32, s: f32) -> f32 {
    let c = level_sigma(level);
    if level > 0u {
        let below = level_sigma(level - 1u);
        if s >= below && s <= c {
            return (s - below) / max(c - below, 1e-6);
        }
    }
    if level < LEVELS {
        let above = level_sigma(level + 1u);
        if s >= c && s <= above {
            return (above - s) / max(above - c, 1e-6);
        }
    } else if s >= c {
        return 1.0;
    }
    return 0.0;
}

// The premultiplied pixel the CPU filter blurs.
fn premultiplied(p: vec2<i32>) -> vec4<f32> {
    let bytes = floor(textureLoad(src_tex, p, 0) * 255.0 + 0.5);
    var rgb = bytes.rgb;
    if bytes.a == 0.0 {
        rgb = vec3<f32>(0.0);
    } else if bytes.a < 255.0 {
        rgb = min(floor(bytes.rgb * (255.0 / bytes.a) + 0.5), vec3<f32>(255.0));
    }
    let straight = vec4<f32>(rgb, bytes.a) / 255.0;
    return vec4<f32>(straight.rgb * straight.a, straight.a);
}

// The weighted sum down the column through `p` of the blurred rows. Weights
// beyond either end go to that end.
fn down_column(p: vec2<i32>) -> vec4<f32> {
    let reach = i32(values[1]);
    let length = i32(size.height);
    let sums = 2 + 2 * reach + 1;
    let low = max(-reach, -p.y);
    let high = min(reach, length - 1 - p.y);
    var total = vec4<f32>(0.0);
    for (var i = low; i <= high; i++) {
        total += textureLoad(src_tex, p + vec2<i32>(0, i), 0) * values[u32(2 + reach + i)];
    }
    let before = values[u32(sums + reach + low)];
    let after = values[u32(sums + 2 * reach + 1)] - values[u32(sums + reach + high + 1)];
    if before > 0.0 {
        total += textureLoad(src_tex, vec2<i32>(p.x, 0), 0) * before;
    }
    if after > 0.0 {
        total += textureLoad(src_tex, vec2<i32>(p.x, length - 1), 0) * after;
    }
    return total;
}

@compute @workgroup_size(8, 8, 1)
fn cs_sharp(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let weight = share(0u, sigma_at(vec2<f32>(p) + vec2<f32>(0.5)));
    textureStore(sum_out, p, premultiplied(p) * weight);
}

@compute @workgroup_size(8, 8, 1)
fn cs_level(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let level = u32(values[level_at()]);
    let weight = share(level, sigma_at(vec2<f32>(p) + vec2<f32>(0.5)));
    var sum = textureLoad(sum_tex, p, 0);
    if weight > 0.0 {
        sum += down_column(p) * weight;
    }
    textureStore(sum_out, p, sum);
}

@compute @workgroup_size(8, 8, 1)
fn cs_finish(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let sum = textureLoad(src_tex, p, 0);
    var straight = vec3<f32>(0.0);
    if sum.a > 1e-7 {
        straight = sum.rgb / sum.a;
    }
    // Quantize the straight result like the CPU surface, then premultiply in
    // integers.
    let color = vec4<f32>(straight, sum.a);
    let q = vec4<u32>(floor(clamp(color, vec4<f32>(0.0), vec4<f32>(1.0)) * 255.0 + 0.5));
    let rgb = (q.rgb * q.a + vec3<u32>(127u)) / 255u;
    textureStore(dst_tex, p, vec4<f32>(vec3<f32>(rgb), f32(q.a)) / 255.0);
}
