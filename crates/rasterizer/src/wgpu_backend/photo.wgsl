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

// `p` modulo a positive `n`, in `0..n` like Rust's `rem_euclid`. WGSL's `%`
// becomes `OpSRem`, which Vulkan leaves undefined if an operand is negative, so
// the remainder is taken from the quotient.
fn floor_mod(p: vec2<i32>, n: vec2<i32>) -> vec2<i32> {
    let r = p - p / n * n;
    return select(r, r + n, r < vec2<i32>(0));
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
        return texel(floor_mod(p, limit));
    }
    return vec4<f32>(0.0);
}

// One of the four samples of `bilinear`, premultiplied and weighted.
fn corner(origin: vec2<i32>, step: vec2<i32>, t: vec2<f32>, edge: u32) -> vec4<f32> {
    let w = select(vec2<f32>(1.0) - t, t, step == vec2<i32>(1));
    let weight = w.x * w.y;
    if weight <= 0.0 {
        return vec4<f32>(0.0);
    }
    let sample = edged(origin + step, edge);
    return vec4<f32>(sample.rgb * sample.a * weight, sample.a * weight);
}

// Bilinear sample, weighted by alpha, of the pixel centres around `p`.
fn bilinear(p: vec2<f32>, edge: u32) -> vec4<f32> {
    let f = p - vec2<f32>(0.5);
    let base = floor(f);
    let t = f - base;
    let origin = vec2<i32>(base);
    let sum = corner(origin, vec2<i32>(0, 0), t, edge) + corner(origin, vec2<i32>(1, 0), t, edge)
        + corner(origin, vec2<i32>(0, 1), t, edge) + corner(origin, vec2<i32>(1, 1), t, edge);
    var color = sum.rgb;
    if sum.a > 0.0 {
        color /= sum.a;
    }
    return vec4<f32>(color, sum.a);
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

// `asin` of a value in 0..=1 to within a few units in the last place. The
// built-in one may be a coarse approximation (Mesa's is off by 2e-4), which
// moves samples enough to change pixels.
fn arcsine(x: f32) -> f32 {
    let upper = x > 0.5;
    var z = x * x;
    var t = x;
    if upper {
        z = 0.5 * (1.0 - x);
        t = sqrt(z);
    }
    let series = 0.16666752 + z * (0.074953003 + z * (0.045470026 + z * (0.024181311 + z * 0.042163199)));
    let angle = t + t * z * series;
    return select(angle, PI / 2.0 - 2.0 * angle, upper);
}

fn sphere(rn: f32, amount: f32) -> f32 {
    var target_radius = sin(rn * PI / 2.0);
    if amount >= 0.0 {
        target_radius = arcsine(rn) * 2.0 / PI;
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

// The mean of four samples 4 pixels away, weighted by alpha.
fn fragment(p: vec2<i32>) -> vec4<f32> {
    var sum = vec4<f32>(0.0);
    for (var i = 0u; i < 4u; i++) {
        var step = vec2<i32>(-4, 0);
        switch i {
            case 1u: { step = vec2<i32>(4, 0); }
            case 2u: { step = vec2<i32>(0, -4); }
            case 3u: { step = vec2<i32>(0, 4); }
            default: {}
        }
        let sample = clamped(p + step);
        sum += vec4<f32>(sample.rgb * sample.a, sample.a) * 0.25;
    }
    return unpremultiplied(sum);
}

fn unpremultiplied(c: vec4<f32>) -> vec4<f32> {
    if c.a > 1e-7 {
        return vec4<f32>(c.rgb / c.a, c.a);
    }
    return vec4<f32>(0.0, 0.0, 0.0, c.a);
}

fn deinterlace(p: vec2<i32>) -> vec4<f32> {
    let eliminate_even = values[1] > 0.5;
    // Line numbers count from one, so the first row is odd.
    if ((p.y & 1) == 0) == eliminate_even {
        return texel(p);
    }
    let has_above = p.y > 0;
    let has_below = p.y + 1 < canvas().y;
    if !has_above && !has_below {
        return texel(p);
    }
    var first = p.y - 1;
    var second = p.y - 1;
    if !has_above {
        first = p.y + 1;
        second = p.y + 1;
    } else if values[2] > 0.5 && has_below {
        second = p.y + 1;
    }
    let a = texel(vec2<i32>(p.x, first));
    let b = texel(vec2<i32>(p.x, second));
    let sum = vec4<f32>(a.rgb * a.a, a.a) * 0.5 + vec4<f32>(b.rgb * b.a, b.a) * 0.5;
    return unpremultiplied(sum);
}

// Scales chroma in YIQ so that luma plus or minus chroma stays broadcast safe.
fn ntsc(c: vec4<f32>) -> vec4<f32> {
    let high = (120.0 - 7.5) / 92.5;
    let low = (-20.0 - 7.5) / 92.5;
    let y = luma(c.rgb);
    var i = 0.595716 * c.r - 0.274453 * c.g - 0.321263 * c.b;
    var q = 0.211456 * c.r - 0.522591 * c.g + 0.311135 * c.b;
    let chroma = sqrt(i * i + q * q);
    if chroma <= 1e-7 {
        return c;
    }
    var k = 1.0;
    if y + chroma > high {
        k = min(k, max((high - y) / chroma, 0.0));
    }
    if y - chroma < low {
        k = min(k, max((y - low) / chroma, 0.0));
    }
    if k >= 1.0 {
        return c;
    }
    i *= k;
    q *= k;
    return vec4<f32>(
        y + 0.9563 * i + 0.6210 * q,
        y - 0.2721 * i - 0.6474 * q,
        y - 1.1070 * i + 1.7046 * q,
        c.a,
    );
}

fn hue_of(c: vec3<f32>, high: f32, d: f32) -> f32 {
    if d <= 0.0 {
        return 0.0;
    }
    var h: f32;
    if high == c.r {
        h = (c.g - c.b) / d;
        h -= floor(h / 6.0) * 6.0;
    } else if high == c.g {
        h = (c.b - c.r) / d + 2.0;
    } else {
        h = (c.r - c.g) / d + 4.0;
    }
    return h / 6.0;
}

fn from_hcm(h: f32, chroma: f32, m: f32) -> vec3<f32> {
    let hp = (h - floor(h)) * 6.0;
    let x = chroma * (1.0 - abs(hp - floor(hp / 2.0) * 2.0 - 1.0));
    var c = vec3<f32>(chroma, 0.0, x);
    switch i32(hp) {
        case 0: { c = vec3<f32>(chroma, x, 0.0); }
        case 1: { c = vec3<f32>(x, chroma, 0.0); }
        case 2: { c = vec3<f32>(0.0, chroma, x); }
        case 3: { c = vec3<f32>(0.0, x, chroma); }
        case 4: { c = vec3<f32>(x, 0.0, chroma); }
        default: {}
    }
    return c + vec3<f32>(m);
}

// Reads the channels as `values[1]` (RGB, HSB or HSL) and writes them as `values[2]`.
fn hsb_hsl(pixel: vec4<f32>) -> vec4<f32> {
    let input = u32(values[1]);
    let output = u32(values[2]);
    if input == output {
        return pixel;
    }
    var rgb = pixel.rgb;
    if input == 1u {
        let chroma = rgb.z * rgb.y;
        rgb = from_hcm(rgb.x, chroma, rgb.z - chroma);
    } else if input == 2u {
        let chroma = (1.0 - abs(2.0 * rgb.z - 1.0)) * rgb.y;
        rgb = from_hcm(rgb.x, chroma, rgb.z - chroma / 2.0);
    }
    if output == 0u {
        return vec4<f32>(rgb, pixel.a);
    }
    let high = max(rgb.r, max(rgb.g, rgb.b));
    let low = min(rgb.r, min(rgb.g, rgb.b));
    let d = high - low;
    let h = hue_of(rgb, high, d);
    if output == 1u {
        var s = 0.0;
        if high > 0.0 {
            s = d / high;
        }
        return vec4<f32>(h, s, high, pixel.a);
    }
    let l = (high + low) / 2.0;
    var s = 0.0;
    if d > 0.0 {
        s = d / max(1.0 - abs(2.0 * l - 1.0), 1e-7);
    }
    return vec4<f32>(h, clamp(s, 0.0, 1.0), l, pixel.a);
}

fn color_to_alpha(pixel: vec4<f32>) -> vec4<f32> {
    let key = vec3<f32>(values[1], values[2], values[3]);
    let transparency = values[4];
    let opacity = values[5];
    var a = 0.0;
    for (var i = 0u; i < 3u; i++) {
        let p = pixel[i];
        let c = key[i];
        if p > c {
            a = max(a, select(1.0, (p - c) / (1.0 - c), c < 1.0));
        } else if p < c {
            a = max(a, select(1.0, (c - p) / c, c > 0.0));
        }
    }
    a = clamp(a, 0.0, 1.0);
    if a <= transparency {
        a = 0.0;
    } else if a >= opacity {
        a = 1.0;
    } else {
        a = clamp((a - transparency) / (opacity - transparency), 0.0, 1.0);
    }
    if a >= 1.0 {
        return pixel;
    }
    var rgb = key;
    if a > 0.0 {
        rgb = clamp(key + (pixel.rgb - key) / a, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return vec4<f32>(rgb, pixel.a * max(a, 0.0));
}

// A 5x5 convolution of the colour channels.
fn custom(p: vec2<i32>) -> vec4<f32> {
    var sum = vec3<f32>(0.0);
    var used = false;
    for (var i = 0u; i < 25u; i++) {
        let weight = values[3u + i];
        if weight != 0.0 {
            used = true;
            sum += clamped(p + vec2<i32>(i32(i % 5u) - 2, i32(i / 5u) - 2)).rgb * weight;
        }
    }
    let pixel = texel(p);
    if !used {
        return pixel;
    }
    return vec4<f32>(sum / values[1] + vec3<f32>(values[2]), pixel.a);
}

fn curve_point(i: u32) -> vec2<f32> {
    return vec2<f32>(values[3u + i * 2u], values[4u + i * 2u]);
}

// Catmull-Rom through the sorted points, held constant beyond both ends.
fn curve_at(t: f32) -> f32 {
    let count = u32(values[2]);
    if count == 0u {
        return 0.0;
    }
    let last = count - 1u;
    if count == 1u || t <= curve_point(0u).x {
        return curve_point(0u).y;
    }
    if t >= curve_point(last).x {
        return curve_point(last).y;
    }
    var i = 0u;
    while i + 1u < last && t > curve_point(i + 1u).x {
        i++;
    }
    let p1 = curve_point(i);
    let p2 = curve_point(i + 1u);
    let span = max(p2.x - p1.x, 1e-6);
    let s = (t - p1.x) / span;
    var m1 = p2.y - p1.y;
    if i > 0u {
        let p0 = curve_point(i - 1u);
        m1 = (p2.y - p0.y) / max(p2.x - p0.x, 1e-6) * span;
    }
    var m2 = p2.y - p1.y;
    if i + 2u <= last {
        let p3 = curve_point(i + 2u);
        m2 = (p3.y - p1.y) / max(p3.x - p1.x, 1e-6) * span;
    }
    let s2 = s * s;
    let s3 = s2 * s;
    return (2.0 * s3 - 3.0 * s2 + 1.0) * p1.y + (s3 - 2.0 * s2 + s) * m1
        + (-2.0 * s3 + 3.0 * s2) * p2.y + (s3 - s2) * m2;
}

fn shear(p: vec2<f32>, half: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(p.x - curve_at(p.y / (half.y * 2.0)) * half.x, p.y);
}

fn zigzag(p: vec2<f32>, half: vec2<f32>) -> vec2<f32> {
    let a = values[1];
    let k = values[2];
    let style = u32(values[3]);
    let radius = min(half.x, half.y);
    let d = p - half;
    let r = length(d);
    if r >= radius || r <= 0.0 || a == 0.0 {
        return p;
    }
    let rn = r / radius;
    let wave = sin(TAU * k * rn) * (1.0 - rn);
    var radial = 0.0;
    var angular = 0.0;
    if style == 0u {
        radial = a * wave * radius / (4.0 * k);
    } else if style == 1u {
        angular = a * wave * PI / (2.0 * k);
    } else {
        radial = a * wave * radius / (8.0 * k);
        angular = a * wave * PI / (4.0 * k);
    }
    // As in `polar`, the axes are spelled out rather than left to `atan2`.
    var theta: f32;
    if d.y == 0.0 {
        theta = select(0.0, PI, d.x < 0.0);
    } else if d.x == 0.0 {
        theta = select(PI * 0.5, -PI * 0.5, d.y < 0.0);
    } else {
        theta = atan2(d.y, d.x);
    }
    theta += angular;
    return half + max(r + radial, 0.0) * vec2<f32>(cos(theta), sin(theta));
}

// The seed stored as two halves from `values[at]`.
fn seed_at(at: u32) -> u32 {
    return u32(values[at]) | (u32(values[at + 1u]) << 16u);
}

// The per-lattice-point random number of `rust_motion_algo`'s noise filters.
fn hash01(x: i32, y: i32, c: u32, seed: u32) -> f32 {
    var h = (bitcast<u32>(x) * 0x8da6b343u) ^ (bitcast<u32>(y) * 0xd8163841u)
        ^ (c * 0xcb1ab31fu) ^ (seed * 0x9e3779b9u);
    h ^= h >> 16u;
    h *= 0x7feb352du;
    h ^= h >> 15u;
    h *= 0x846ca68bu;
    h ^= h >> 16u;
    return f32(h >> 8u) / 16777216.0;
}

// The noise of one channel of the pixel at `p`.
fn channel_noise(p: vec2<i32>, c: u32) -> f32 {
    let amount = values[1];
    let channel = select(c, 0u, values[3] > 0.5);
    let seed = seed_at(4u);
    if values[2] > 0.5 {
        let u1 = max(hash01(p.x, p.y, channel * 2u + 101u, seed), 1e-7);
        let u2 = hash01(p.x, p.y, channel * 2u + 102u, seed);
        return sqrt(-2.0 * log(u1)) * cos(TAU * u2) * amount * 0.5;
    }
    return (hash01(p.x, p.y, channel, seed) - 0.5) * 2.0 * amount;
}

fn add_noise(p: vec2<i32>) -> vec4<f32> {
    let pixel = texel(p);
    if pixel.a <= 0.0 {
        return pixel;
    }
    let noise = vec3<f32>(channel_noise(p, 0u), channel_noise(p, 1u), channel_noise(p, 2u));
    return vec4<f32>(pixel.rgb + noise, pixel.a);
}

// `a / b` rounded down, for a positive `b`; see `floor_mod` for why this does
// not use `%`.
fn floor_div(a: i32, b: i32) -> i32 {
    let q = a / b;
    if a - q * b < 0 {
        return q - 1;
    }
    return q;
}

fn mezzo_lines(p: vec2<i32>, c: u32, seed: u32, len: i32) -> f32 {
    let phase = i32(hash01(0, p.y, c + 40u, seed) * f32(len));
    return hash01(floor_div(p.x + phase, len), p.y, c, seed);
}

fn mezzo_strokes(p: vec2<i32>, c: u32, seed: u32, len: i32) -> f32 {
    let d = p.x - p.y;
    let phase = i32(hash01(d, 0, c + 50u, seed) * f32(len));
    return hash01(floor_div(p.x + p.y + phase, len), d, c + 60u, seed);
}

fn mezzo_threshold(p: vec2<i32>, c: u32, seed: u32) -> f32 {
    switch u32(values[1]) {
        case 0u: { return hash01(p.x, p.y, c, seed); }
        case 1u: { return hash01(p.x / 2, p.y / 2, c, seed); }
        case 2u: {
            return 0.5 * hash01(p.x, p.y, c, seed) + 0.5 * hash01(p.x / 3, p.y / 3, c + 7u, seed);
        }
        case 3u: { return hash01(p.x / 3, p.y / 3, c, seed); }
        case 4u: { return mezzo_lines(p, c, seed, 6); }
        case 5u: { return mezzo_lines(p, c, seed, 14); }
        case 6u: { return mezzo_lines(p, c, seed, 32); }
        case 7u: { return mezzo_strokes(p, c, seed, 5); }
        case 8u: { return mezzo_strokes(p, c, seed, 10); }
        default: { return mezzo_strokes(p, c, seed, 20); }
    }
}

fn mezzotint(p: vec2<i32>) -> vec4<f32> {
    let pixel = texel(p);
    let seed = seed_at(2u);
    let threshold = vec3<f32>(
        mezzo_threshold(p, 0u, seed),
        mezzo_threshold(p, 1u, seed),
        mezzo_threshold(p, 2u, seed),
    );
    return vec4<f32>(select(vec3<f32>(0.0), vec3<f32>(1.0), pixel.rgb > threshold), pixel.a);
}

fn ring(i: u32) -> vec2<i32> {
    switch i {
        case 0u: { return vec2<i32>(1, 0); }
        case 1u: { return vec2<i32>(1, 1); }
        case 2u: { return vec2<i32>(0, 1); }
        case 3u: { return vec2<i32>(-1, 1); }
        case 4u: { return vec2<i32>(-1, 0); }
        case 5u: { return vec2<i32>(-1, -1); }
        case 6u: { return vec2<i32>(0, -1); }
        default: { return vec2<i32>(1, -1); }
    }
}

fn diffuse(p: vec2<i32>) -> vec4<f32> {
    let mode = u32(values[1]);
    let seed = seed_at(2u);
    let pixel = texel(p);
    let own = luma(pixel.rgb);
    if mode == 3u {
        // Anisotropic: move half way to the most similar neighbour.
        let start = u32(hash01(p.x, p.y, 3u, seed) * 8.0);
        var best = 3.4e38;
        var step = vec2<i32>(0);
        for (var k = 0u; k < 8u; k++) {
            let candidate = ring((start + k) % 8u);
            let difference = abs(luma(clamped(p + candidate).rgb) - own);
            if difference < best {
                best = difference;
                step = candidate;
            }
        }
        return 0.5 * (pixel + clamped(p + step));
    }
    let dx = i32(hash01(p.x, p.y, 1u, seed) * 3.0) - 1;
    let dy = i32(hash01(p.x, p.y, 2u, seed) * 3.0) - 1;
    let other = clamped(p + vec2<i32>(dx, dy));
    if other.a <= 0.0 && pixel.a > 0.0 && mode != 0u {
        return pixel;
    }
    if (mode == 1u && !(luma(other.rgb) < own)) || (mode == 2u && !(luma(other.rgb) > own)) {
        return pixel;
    }
    return other;
}

// Whether a channel is above the level, compared in bytes so that it is exact.
fn above(p: vec2<i32>, c: u32) -> bool {
    return floor(clamped(p)[c] * 255.0 + 0.5) > values[1];
}

// The value of one channel of Trace Contour: 0 on the contour, 1 elsewhere.
fn contour(p: vec2<i32>, c: u32) -> f32 {
    let upper = values[2] > 0.5;
    let me = above(p, c);
    let line = me == upper
        && (above(p + vec2<i32>(1, 0), c) != me || above(p + vec2<i32>(-1, 0), c) != me
            || above(p + vec2<i32>(0, 1), c) != me || above(p + vec2<i32>(0, -1), c) != me);
    return select(1.0, 0.0, line);
}

fn trace_contour(p: vec2<i32>) -> vec4<f32> {
    return vec4<f32>(contour(p, 0u), contour(p, 1u), contour(p, 2u), texel(p).a);
}

// One jittered dot per cell over the background colour.
fn pointillize(p: vec2<i32>) -> vec4<f32> {
    let cell = values[1];
    let seed = seed_at(2u);
    let background = vec4<f32>(values[4], values[5], values[6], values[7]);
    let at = vec2<f32>(p) + vec2<f32>(0.5);
    let home = vec2<i32>(floor(at / cell));
    var found = false;
    var depth = 0.0;
    var winner = vec2<i32>(0);
    var site = vec2<f32>(0.0);
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let g = home + vec2<i32>(dx, dy);
            let jitter = vec2<f32>(hash01(g.x, g.y, 11u, seed), hash01(g.x, g.y, 12u, seed));
            let point = (vec2<f32>(g) + vec2<f32>(0.1) + 0.8 * jitter) * cell;
            let radius = cell * (0.45 + 0.35 * hash01(g.x, g.y, 13u, seed));
            let inside = radius - distance(point, at);
            if inside > -0.5 && (!found || inside > depth) {
                found = true;
                depth = inside;
                winner = g;
                site = point;
            }
        }
    }
    let original = texel(p).a;
    var result = vec4<f32>(background.rgb, max(original, min(background.a, 1.0)));
    if found {
        var dot_color = clamped(vec2<i32>(floor(site)));
        let j = (hash01(winner.x, winner.y, 17u, seed) - 0.5) * 0.08;
        dot_color = vec4<f32>(
            clamp(dot_color.rgb + vec3<f32>(j), vec3<f32>(0.0), vec3<f32>(1.0)),
            dot_color.a,
        );
        result += (dot_color - result) * clamp(depth + 0.5, 0.0, 1.0);
    }
    return result;
}

// The mean along a line, as taps of `(dx, dy, weight)`.
fn motion(p: vec2<i32>) -> vec4<f32> {
    var sum = vec4<f32>(0.0);
    let count = u32(values[1]);
    for (var i = 0u; i < count; i++) {
        let at = 2u + i * 3u;
        let sample = clamped(p + vec2<i32>(i32(values[at]), i32(values[at + 1u])));
        sum += vec4<f32>(sample.rgb * sample.a, sample.a) * values[at + 2u];
    }
    return unpremultiplied(sum);
}

// Whether a colour channel of `q` is further from `centre` than the threshold,
// compared in the CPU's values.
fn differs(q: vec3<f32>, centre: vec3<f32>) -> bool {
    let a = vec3<u32>(floor(q * 255.0 + 0.5));
    let b = vec3<u32>(floor(centre * 255.0 + 0.5));
    for (var c = 0u; c < 3u; c++) {
        if abs(values[4u + a[c]] - values[4u + b[c]]) > values[3] {
            return true;
        }
    }
    return false;
}

// Smart Blur: the mean of the neighbours close in colour to the pixel, or its
// edges in white.
fn smart_blur(p: vec2<i32>) -> vec4<f32> {
    let pixel = texel(p);
    let mode = u32(values[1]);
    if mode != 0u {
        let edge = differs(clamped(p + vec2<i32>(1, 0)).rgb, pixel.rgb)
            || differs(clamped(p + vec2<i32>(0, 1)).rgb, pixel.rgb)
            || differs(clamped(p + vec2<i32>(-1, 0)).rgb, pixel.rgb)
            || differs(clamped(p + vec2<i32>(0, -1)).rgb, pixel.rgb);
        if edge {
            return vec4<f32>(vec3<f32>(1.0), pixel.a);
        }
        if mode == 1u {
            return vec4<f32>(vec3<f32>(0.0), pixel.a);
        }
        return pixel;
    }
    var sum = vec4<f32>(0.0);
    var count = 0.0;
    let offsets = u32(values[2]);
    for (var i = 0u; i < offsets; i++) {
        let at = 260u + i * 2u;
        let q = clamped(p + vec2<i32>(i32(values[at]), i32(values[at + 1u])));
        if differs(q.rgb, pixel.rgb) {
            continue;
        }
        sum += vec4<f32>(q.rgb * q.a, q.a);
        count += 1.0;
    }
    if count > 0.0 {
        return unpremultiplied(sum / count);
    }
    return pixel;
}

// Radial Blur: the mean of samples about a centre, on an arc or along the ray
// towards it, one per pixel of the path up to a limit.
fn radial_blur(centre: vec2<f32>) -> vec4<f32> {
    let spin = values[1] < 0.5;
    let sweep = values[2];
    let hub = vec2<f32>(canvas()) * vec2<f32>(values[4], values[5]);
    let d = centre - hub;
    let n = u32(clamp(ceil(sweep * length(d)), 1.0, values[3]));
    var sum = vec4<f32>(0.0);
    for (var i = 0u; i <= n; i++) {
        var at: vec2<f32>;
        if spin {
            let t = (f32(i) / f32(n) - 0.5) * sweep;
            let s = sin(t);
            let c = cos(t);
            at = hub + vec2<f32>(d.x * c - d.y * s, d.x * s + d.y * c);
        } else {
            at = hub + d * (1.0 - sweep * f32(i) / f32(n));
        }
        let q = bilinear(at, EDGE_TRANSPARENT);
        sum += vec4<f32>(q.rgb * q.a, q.a);
    }
    return unpremultiplied(sum * (1.0 / f32(n + 1u)));
}

// Smooth value noise in [0, 1).
fn value_noise(at: vec2<f32>, seed: u32) -> f32 {
    let cell = vec2<i32>(floor(at));
    let t = at - vec2<f32>(cell);
    let s = t * t * (3.0 - 2.0 * t);
    let a = hash01(cell.x, cell.y, 0u, seed);
    let b = hash01(cell.x + 1, cell.y, 0u, seed);
    let c = hash01(cell.x, cell.y + 1, 0u, seed);
    let d = hash01(cell.x + 1, cell.y + 1, 0u, seed);
    let top = a + (b - a) * s.x;
    let bottom = c + (d - c) * s.x;
    return top + (bottom - top) * s.y;
}

// Vertical streaks between the foreground and background colours.
fn fibers(p: vec2<i32>) -> vec4<f32> {
    var frequency = vec2<f32>(values[1], values[2]);
    let variance = values[3];
    let seed = seed_at(4u);
    let at = vec2<f32>(p);
    var sum = 0.0;
    var amplitude = 1.0;
    var total = 0.0;
    for (var octave = 0u; octave < 4u; octave++) {
        sum += value_noise(at * frequency, seed + octave * 977u) * amplitude;
        total += amplitude;
        amplitude *= 0.55;
        frequency *= 2.0;
    }
    // Fine per-column grain gives the hairline texture.
    let grain = value_noise(vec2<f32>(at.x * 0.9, at.y * values[2] * 0.25), seed ^ 0x5bd1u) - 0.5;
    let t = clamp((sum / total - 0.5) * (1.6 + variance / 40.0) + 0.5 + grain * 0.25, 0.0, 1.0);
    let fg = vec3<f32>(values[6], values[7], values[8]);
    let bg = vec3<f32>(values[10], values[11], values[12]);
    return vec4<f32>(fg + (bg - fg) * t, 1.0);
}

fn power8(v: f32) -> f32 {
    let square = v * v;
    let fourth = square * square;
    return fourth * fourth;
}

// Lens Flare: a screened glow, rays, halo ring and ghost discs along the line
// through the canvas centre.
fn lens_flare(p: vec2<i32>) -> vec4<f32> {
    let pixel = texel(p);
    let extent = vec2<f32>(canvas());
    let s = max(length(extent), 1.0) / 1000.0;
    let hub = vec2<f32>(values[2], values[3]) * extent;
    let middle = extent / 2.0;
    let at = vec2<f32>(p) + vec2<f32>(0.5);
    let delta = at - hub;
    let d = length(delta);
    let core = d / (values[4] * s);
    let glow = values[5];
    let g = exp(-(core * core)) + 0.35 * exp(-d / (glow * s));
    var f = g * vec3<f32>(1.0, 0.95, 0.85);
    let rays = values[8];
    if rays > 0.0 {
        var angle = 0.0;
        if d > 0.0 {
            angle = atan2(delta.y, delta.x);
        }
        let narrow = sin(angle * 7.0 + 1.3) * 0.5 + 0.5;
        let spread = power8(sin(angle * 12.0) * 0.5 + 0.5)
            + power8(narrow) * narrow * narrow * narrow * narrow * 0.6;
        f += vec3<f32>(rays * spread * exp(-d / (glow * 1.6 * s)) * 0.6);
    }
    if values[9] > 0.0 {
        let streak = exp(-(abs(delta.y) / (2.5 * s))) * exp(-(abs(delta.x) / (450.0 * s)));
        f += streak * vec3<f32>(0.5, 0.7, 1.0);
    }
    let ring = values[6];
    if ring > 0.0 {
        let width = values[7] * s;
        let r = (vec3<f32>(d) - ring * s * vec3<f32>(1.04, 1.0, 0.96)) / width;
        f += 0.18 * exp(-r * r);
    }
    let count = u32(values[10]);
    for (var i = 0u; i < count; i++) {
        let base = 11u + i * 6u;
        let centre = hub + (middle - hub) * values[base] * 2.0;
        let gd = length(at - centre) / (values[base + 1u] * s);
        // The CPU's `smoothstep(1.0, 0.85, gd)` is a step at 0.85.
        if gd < 1.2 && gd >= 0.85 {
            let e = 0.6 + 0.4 * gd;
            let tint = vec3<f32>(values[base + 2u], values[base + 3u], values[base + 4u]);
            f += e * values[base + 5u] * tint;
        }
    }
    let a = min(max(f * values[1], vec3<f32>(0.0)), vec3<f32>(1.0));
    return vec4<f32>(vec3<f32>(1.0) - (vec3<f32>(1.0) - pixel.rgb) * (vec3<f32>(1.0) - a), pixel.a);
}

// The surface height Lighting Effects reads at `p`.
fn relief(p: vec2<i32>) -> f32 {
    let pixel = clamped(p);
    var v = 0.0;
    switch u32(values[7]) {
        case 1u: { v = pixel.r; }
        case 2u: { v = pixel.g; }
        case 3u: { v = pixel.b; }
        case 4u: { v = pixel.a; }
        case 5u: { v = luma(pixel.rgb); }
        default: {}
    }
    if values[8] > 0.5 {
        return v;
    }
    return 1.0 - v;
}

fn normalised(v: vec3<f32>) -> vec3<f32> {
    return v / max(length(v), 1e-9);
}

// Lighting Effects: Blinn-Phong shading of the image as a surface under spot,
// point and infinite lights.
fn lighting(p: vec2<i32>) -> vec4<f32> {
    let pixel = texel(p);
    let extent = vec2<f32>(canvas());
    let short_side = max(min(extent.x, extent.y), 1.0);
    let height = values[1] * short_side;
    let at = vec2<f32>(p) + vec2<f32>(0.5);
    var normal = vec3<f32>(0.0, 0.0, 1.0);
    if u32(values[7]) != 0u && height > 0.0 {
        let hx = (relief(p + vec2<i32>(1, 0)) - relief(p - vec2<i32>(1, 0))) * 0.5 * height;
        let hy = (relief(p + vec2<i32>(0, 1)) - relief(p - vec2<i32>(0, 1))) * 0.5 * height;
        normal = normalised(vec3<f32>(-hx, -hy, 1.0));
    }
    let base = pixel.rgb;
    var lit = vec3<f32>(values[6]);
    var shine = vec3<f32>(0.0);
    let count = u32(values[9]);
    for (var i = 0u; i < count; i++) {
        let l = 10u + i * 16u;
        let kind = u32(values[l]);
        let position = vec3<f32>(
            values[l + 1u] * extent.x,
            values[l + 2u] * extent.y,
            values[l + 3u] * short_side,
        );
        let towards = vec3<f32>(position.xy - at, position.z);
        var direction = vec3<f32>(values[l + 11u], values[l + 12u], values[l + 13u]);
        var attenuation = 1.0;
        if kind == 1u {
            direction = normalised(towards);
            let reach = max(values[l + 10u] * short_side, 1.0);
            let fall = clamp(1.0 - length(towards.xy) / reach, 0.0, 1.0);
            attenuation = fall * fall;
        } else if kind == 2u {
            direction = normalised(towards);
            let target_point = vec3<f32>(
                values[l + 4u] * extent.x,
                values[l + 5u] * extent.y,
                0.0,
            );
            let axis = normalised(target_point - position);
            let outer = values[l + 14u];
            let t = clamp((-dot(direction, axis) - outer) / (values[l + 15u] - outer), 0.0, 1.0);
            attenuation = t * t * (3.0 - 2.0 * t);
        }
        if attenuation <= 0.0 {
            continue;
        }
        let strength = values[l + 6u] * attenuation;
        let colour = vec3<f32>(values[l + 7u], values[l + 8u], values[l + 9u]);
        let facing = max(dot(normal, direction), 0.0);
        let halfway = normalised(direction + vec3<f32>(0.0, 0.0, 1.0));
        let cosine = max(dot(normal, halfway), 0.0);
        var highlight = 0.0;
        if cosine > 0.0 {
            highlight = pow(cosine, values[2]) * values[3];
        }
        lit += facing * strength * colour;
        // Metallic highlights take the surface colour; plastic ones the light's.
        let metal = values[4];
        shine += highlight * max(strength, 0.0) * (colour * (1.0 - metal) + base * metal);
    }
    return vec4<f32>(max((base * lit + shine) * values[5], vec3<f32>(0.0)), pixel.a);
}

// The displacement map at `(u, v)` in map pixels, clamped to its edges.
fn displacement(uv: vec2<f32>, extent: vec2<i32>) -> vec2<f32> {
    let f = uv - vec2<f32>(0.5);
    let base = floor(f);
    let t = f - base;
    let origin = vec2<i32>(base);
    var samples: array<vec2<f32>, 4>;
    for (var i = 0u; i < 4u; i++) {
        let step = vec2<i32>(i32(i & 1u), i32(i >> 1u));
        let q = clamp(origin + step, vec2<i32>(0), extent - 1);
        let at = 7u + u32(q.y * extent.x + q.x) * 2u;
        samples[i] = vec2<f32>(values[at], values[at + 1u]);
    }
    let top = samples[0] + (samples[1] - samples[0]) * t.x;
    let bottom = samples[2] + (samples[3] - samples[2]) * t.x;
    return top + (bottom - top) * t.y;
}

// Displace: the map shifts pixels, mid-grey not at all.
fn displace(p: vec2<i32>) -> vec4<f32> {
    let extent = vec2<i32>(i32(values[5]), i32(values[6]));
    if extent.x == 0 {
        return texel(p);
    }
    let at = vec2<f32>(p) + vec2<f32>(0.5);
    var uv: vec2<f32>;
    if values[3] > 0.5 {
        uv = at / vec2<f32>(canvas()) * vec2<f32>(extent);
    } else {
        uv = vec2<f32>(floor_mod(p, extent)) + vec2<f32>(0.5);
    }
    let shift = (displacement(uv, extent) - vec2<f32>(0.5)) * 2.0
        * vec2<f32>(values[1], values[2]);
    return bilinear(at + shift, u32(values[4]));
}

// A bilinear sample with its position held inside the canvas, as premultiplied
// sums: colour times alpha, and alpha.
fn held_sample(at: vec2<f32>) -> vec4<f32> {
    let limit = canvas() - 1;
    let f = clamp(at - vec2<f32>(0.5), vec2<f32>(0.0), vec2<f32>(limit));
    let origin = vec2<i32>(floor(f));
    let t = f - vec2<f32>(origin);
    var sum = vec4<f32>(0.0);
    for (var i = 0u; i < 4u; i++) {
        let step = vec2<i32>(i32(i & 1u), i32(i >> 1u));
        let w = select(vec2<f32>(1.0) - t, t, step == vec2<i32>(1));
        let weight = w.x * w.y;
        if weight <= 0.0 {
            continue;
        }
        let q = texel(min(origin + step, limit));
        let a = q.a * weight;
        sum += vec4<f32>(q.rgb * a, a);
    }
    return sum;
}

// Spin Blur: inside the first ellipse holding the pixel, the mean along an arc
// about its centre, feathered at the rim.
fn spin_blur(p: vec2<i32>) -> vec4<f32> {
    var pixel = texel(p);
    let extent = vec2<f32>(canvas());
    let short_side = max(min(extent.x, extent.y), 1.0);
    let at = vec2<f32>(p) + vec2<f32>(0.5);
    let count = u32(values[1]);
    for (var pin = 0u; pin < count; pin++) {
        let base = 2u + pin * 7u;
        let centre = vec2<f32>(values[base], values[base + 1u]) * extent;
        let radius = vec2<f32>(values[base + 2u], values[base + 3u]);
        let s = values[base + 4u];
        let c = values[base + 5u];
        let d = at - centre;
        let turned = vec2<f32>(d.x * c + d.y * s, -d.x * s + d.y * c);
        let uv = turned / (max(radius, vec2<f32>(1e-3)) * short_side);
        let e = length(uv);
        if e >= 1.0 {
            continue;
        }
        let arc = values[base + 6u];
        let travel = max(e * max(radius.x, radius.y) * short_side, 0.0);
        let samples = u32(clamp(ceil(arc * travel / 2.0), 2.0, 64.0));
        var sum = vec4<f32>(0.0);
        for (var j = 0u; j < samples; j++) {
            let phi = arc * (f32(j) / f32(samples - 1u) - 0.5);
            let sp = sin(phi);
            let cp = cos(phi);
            let r = vec2<f32>(uv.x * cp - uv.y * sp, uv.x * sp + uv.y * cp);
            let l = r * radius * short_side;
            sum += held_sample(centre + vec2<f32>(l.x * c - l.y * s, l.x * s + l.y * c));
        }
        let mean = unpremultiplied(sum / f32(samples));
        let t = clamp((e - 0.85) / (1.0 - 0.85), 0.0, 1.0);
        let k = 1.0 - t * t * (3.0 - 2.0 * t);
        pixel += (mean - pixel) * k;
        break;
    }
    return pixel;
}

// Path Blur: motion blur along the nearest paths, weighted by inverse squared
// distance.
fn path_blur(p: vec2<i32>) -> vec4<f32> {
    let extent = vec2<f32>(canvas());
    let at = vec2<f32>(p) + vec2<f32>(0.5);
    var direction = vec2<f32>(0.0);
    var reach = 0.0;
    var total = 0.0;
    var next = 2u;
    let count = u32(values[1]);
    for (var path = 0u; path < count; path++) {
        let speed = values[next];
        let taper = values[next + 1u];
        let points = u32(values[next + 2u]);
        let first = next + 3u;
        next = first + points * 2u;
        var length_sum = 0.0;
        for (var i = 1u; i < points; i++) {
            let v = first + i * 2u;
            let a = vec2<f32>(values[v - 2u], values[v - 1u]) * extent;
            let b = vec2<f32>(values[v], values[v + 1u]) * extent;
            length_sum += length(b - a);
        }
        length_sum = max(length_sum, 1e-3);
        var run = 0.0;
        for (var i = 1u; i < points; i++) {
            let v = first + i * 2u;
            let a = vec2<f32>(values[v - 2u], values[v - 1u]) * extent;
            let b = vec2<f32>(values[v], values[v + 1u]) * extent;
            let segment = b - a;
            let l = length(segment);
            let t0 = run / length_sum;
            let t1 = (run + l) / length_sum;
            run += l;
            let squared = max(dot(segment, segment), 1e-6);
            let t = clamp(dot(at - a, segment) / squared, 0.0, 1.0);
            let off = at - a - segment * t;
            let weight = 1.0 / (dot(off, off) + 1.0);
            let along = t0 + (t1 - t0) * t;
            direction += weight * segment / sqrt(squared);
            reach += weight * speed * (1.0 - taper * along);
            total += weight;
        }
    }
    if total <= 0.0 {
        return texel(p);
    }
    let size = length(direction);
    let span = reach / total;
    if size < 1e-6 || span < 0.5 {
        return texel(p);
    }
    let unit = direction / size;
    // The margin keeps a whole number of steps from rounding up, as on the CPU.
    let samples = u32(clamp(ceil(span / 1.5 - 1e-3) + 1.0, 2.0, 64.0));
    var sum = vec4<f32>(0.0);
    for (var j = 0u; j < samples; j++) {
        let o = span * (f32(j) / f32(samples - 1u) - 0.5);
        sum += held_sample(at + unit * o);
    }
    return unpremultiplied(sum / f32(samples));
}

// Square tiles of the canvas, each shifted by a random offset; later tiles are
// drawn on top.
fn tiles(p: vec2<i32>) -> vec4<f32> {
    let limit = vec2<f32>(canvas());
    let side = max(min(limit.x, limit.y) / values[1], 1.0);
    let reach = values[2] * side;
    let seed = seed_at(4u);
    let f = vec2<f32>(p) + vec2<f32>(0.5);
    let grid = vec2<i32>(floor(f / side));
    var found = false;
    var shift = vec2<f32>(0.0);
    // Row-major order, so the last tile found is the topmost.
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let cell = grid + vec2<i32>(dx, dy);
            let corner = vec2<f32>(cell) * side;
            if any(cell < vec2<i32>(0)) || any(corner >= limit) {
                continue;
            }
            let random = vec2<f32>(
                hash01(cell.x, cell.y, 31u, seed),
                hash01(cell.x, cell.y, 32u, seed),
            );
            let offset = (random * 2.0 - 1.0) * reach;
            let local = f - offset - corner;
            if all(local >= vec2<f32>(0.0)) && all(local < vec2<f32>(side)) {
                found = true;
                shift = offset;
            }
        }
    }
    if found {
        return clamped(vec2<i32>(floor(f - shift)));
    }
    switch u32(values[3]) {
        case 0u: { return vec4<f32>(values[10], values[11], values[12], values[13]); }
        case 1u: { return vec4<f32>(values[6], values[7], values[8], values[9]); }
        case 2u: {
            let pixel = texel(p);
            return vec4<f32>(vec3<f32>(1.0) - pixel.rgb, pixel.a);
        }
        default: { return texel(p); }
    }
}

// Streaks trailing downwind from edges, or (Stagger) shifted row segments.
fn wind(p: vec2<i32>) -> vec4<f32> {
    let method = u32(values[1]);
    let d = select(1, -1, values[2] > 0.5);
    let seed = seed_at(3u);
    if method == 2u {
        let segment = 8 + i32(hash01(0, p.y, 41u, seed) * 32.0);
        let phase = i32(hash01(1, p.y, 42u, seed) * f32(segment));
        let h = hash01(floor_div(p.x * d + phase, segment), p.y, 43u, seed);
        return clamped(vec2<i32>(p.x - d * i32(h * h * 12.0), p.y));
    }
    let longest = select(16, 40, method == 1u);
    let strength = select(4.0, 8.0, method == 1u);
    var best = 0.0;
    var source = p.x;
    for (var k = 1; k <= longest; k++) {
        let s = p.x - d * k;
        let h = hash01(s, p.y, 44u, seed);
        let length = max(h * h * f32(longest), 1.0);
        if f32(k) > length {
            continue;
        }
        let here = luma(clamped(vec2<i32>(s, p.y)).rgb);
        let before = luma(clamped(vec2<i32>(s - d, p.y)).rgb);
        let contrast = min(abs(here - before) * strength, 1.0);
        let weight = contrast * (1.0 - f32(k) / (length + 1.0));
        if weight > best {
            best = weight;
            source = s;
        }
    }
    var pixel = texel(p);
    if best > 0.0 {
        pixel += (clamped(vec2<i32>(source, p.y)) - pixel) * best;
    }
    return pixel;
}

// Returns `x` as a value the compiler cannot see through, so the operation
// that produced it stays one correctly rounded `f32` operation instead of being
// fused or reordered with the next. `values[1]` is zero.
fn exact(x: f32) -> f32 {
    return bitcast<f32>(bitcast<u32>(x) ^ bitcast<u32>(values[1]));
}

// `x / 9` rounded to nearest, for zero and normal positive `x`; the built-in
// division may be off by a few units in the last place.
fn ninth(x: f32) -> f32 {
    let bits = bitcast<u32>(x);
    if (bits & 0x7fffffffu) == 0u {
        return 0.0;
    }
    let mantissa = (bits & 0x7fffffu) | 0x800000u;
    var shift = 4u;
    if (mantissa << 4u) / 9u >= 0x1000000u {
        shift = 3u;
    }
    let numerator = mantissa << shift;
    var quotient = numerator / 9u;
    if 2u * (numerator - 9u * quotient) > 9u {
        quotient += 1u;
    }
    // A quotient rounded up to 2^24 carries into the exponent.
    return bitcast<f32>((((bits >> 23u) - shift) << 23u) + (quotient - 0x800000u));
}

struct Window {
    variance: f32,
    total: vec4<u32>,
}

// The variance of the lightness and the sum of the 3×3 window at `origin`, with
// the CPU's order of operations.
fn facet_window(origin: vec2<i32>) -> Window {
    var total = vec4<u32>(0u);
    var sum = 0.0;
    var squares = 0.0;
    for (var dy = 0; dy < 3; dy++) {
        for (var dx = 0; dx < 3; dx++) {
            let bytes = vec4<u32>(clamped(origin + vec2<i32>(dx, dy)) * 255.0 + vec4<f32>(0.5));
            total += bytes;
            let red = exact(0.299 * values[2u + bytes.r]);
            let green = exact(0.587 * values[2u + bytes.g]);
            let blue = exact(0.114 * values[2u + bytes.b]);
            let light = exact(exact(red + green) + blue);
            sum = exact(sum + light);
            squares = exact(squares + exact(light * light));
        }
    }
    let mean = ninth(sum);
    return Window(exact(ninth(squares) - exact(mean * mean)), total);
}

// Each pixel takes the mean of whichever of the four windows around it has the
// least variance in lightness; the first one wins a tie.
fn facet(p: vec2<i32>) -> vec4<f32> {
    var best = facet_window(p + vec2<i32>(-2, -2));
    for (var i = 1u; i < 4u; i++) {
        let origin = vec2<i32>(i32(i & 1u), i32(i >> 1u)) * 2 - vec2<i32>(2);
        let window = facet_window(p + origin);
        if window.variance < best.variance {
            best = window;
        }
    }
    return vec4<f32>((best.total + vec4<u32>(4u)) / vec4<u32>(9u)) / 255.0;
}

// How much of the pixel at `at` (canvas coordinates) the dots of one
// channel's screen cover.
fn halftone_coverage(at: vec2<f32>, channel: u32) -> f32 {
    let cell = values[2];
    let offset = values[3];
    let largest = values[4];
    let s = values[5u + 2u * channel];
    let c = values[6u + 2u * channel];
    let screen = vec2<f32>(at.x * c + at.y * s, -at.x * s + at.y * c);
    let home = floor(screen / cell);
    var coverage = 0.0;
    for (var dj = -1; dj <= 1; dj++) {
        for (var di = -1; di <= 1; di++) {
            let mu = exact((home.x + f32(di) + 0.5) * cell);
            let mv = exact((home.y + f32(dj) + 0.5) * cell);
            let d = distance(screen, vec2<f32>(mu, mv));
            if d >= largest + 0.5 {
                continue;
            }
            // The dot's centre in canvas space, rounded as the CPU does: the
            // pixels it is measured from depend on the last bit.
            let x = exact(exact(mu * c) - exact(mv * s));
            let y = exact(exact(mu * s) + exact(mv * c));
            var total = 0.0;
            for (var tap = 0u; tap < 5u; tap++) {
                var tap_at = vec2<f32>(x, y);
                if tap > 0u {
                    let right = ((tap - 1u) & 1u) == 1u;
                    let down = tap > 2u;
                    tap_at.x = exact(x + select(-offset, offset, right));
                    tap_at.y = exact(y + select(-offset, offset, down));
                }
                total += clamped(vec2<i32>(floor(tap_at)))[channel];
            }
            let value = clamp(total / 5.0, 0.0, 1.0);
            let ink = 1.0 - value;
            let touch = PI / 4.0;
            var radius: f32;
            if ink <= touch {
                radius = cell * sqrt(ink / PI);
            } else {
                radius = cell * (0.5 + (ink - touch) / (1.0 - touch) * (0.70710677 - 0.5));
            }
            coverage = max(coverage, min(clamp(radius - d + 0.5, 0.0, 1.0), PI * radius * radius));
        }
    }
    return coverage;
}

fn color_halftone(p: vec2<i32>) -> vec4<f32> {
    let at = vec2<f32>(p) + vec2<f32>(0.5);
    let ink = vec3<f32>(
        halftone_coverage(at, 0u),
        halftone_coverage(at, 1u),
        halftone_coverage(at, 2u),
    );
    return vec4<f32>(vec3<f32>(1.0) - ink, texel(p).a);
}

// Every filter has its own entry point, and so its own pipeline: WARP, the
// software D3D12 adapter, crashes running one that holds all of them.

fn centre_of(p: vec2<i32>) -> vec2<f32> {
    return vec2<f32>(p) + vec2<f32>(0.5);
}

fn half_size() -> vec2<f32> {
    return vec2<f32>(canvas()) / 2.0;
}

fn desaturate(p: vec2<i32>) -> vec4<f32> {
    let pixel = texel(p);
    return vec4<f32>(vec3<f32>(luma(pixel.rgb)), pixel.a);
}

fn inside_canvas(gid: vec3<u32>) -> bool {
    return gid.x < size.width && gid.y < size.height;
}

// Quantizes a straight result like the CPU surface, then premultiplies in
// integers.
fn store(p: vec2<i32>, color: vec4<f32>) {
    let q = vec4<u32>(floor(clamp(color, vec4<f32>(0.0), vec4<f32>(1.0)) * 255.0 + 0.5));
    let rgb = (q.rgb * q.a + vec3<u32>(127u)) / 255u;
    textureStore(dst_tex, p, vec4<f32>(vec3<f32>(rgb), f32(q.a)) / 255.0);
}

@compute @workgroup_size(8, 8, 1)
fn cs_desaturate(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, desaturate(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_offset(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, offset(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_emboss(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, emboss(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_find_edges(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, find_edges(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_twirl(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, bilinear(twirl(centre_of(p), half_size()), EDGE_REPEAT));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_pinch(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, bilinear(pinch(centre_of(p), half_size()), EDGE_REPEAT));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_spherize(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, bilinear(spherize(centre_of(p), half_size()), EDGE_REPEAT));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_ripple(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, bilinear(ripple(centre_of(p)), EDGE_REPEAT));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_polar(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, bilinear(polar(centre_of(p), half_size()), EDGE_REPEAT));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_wave(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, bilinear(wave(centre_of(p)), u32(values[3])));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_fragment(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, fragment(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_deinterlace(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, deinterlace(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_ntsc(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, ntsc(texel(p)));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_hsb_hsl(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, hsb_hsl(texel(p)));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_color_to_alpha(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, color_to_alpha(texel(p)));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_custom(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, custom(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_shear(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, bilinear(shear(centre_of(p), half_size()), u32(values[1])));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_zigzag(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, bilinear(zigzag(centre_of(p), half_size()), EDGE_REPEAT));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_add_noise(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, add_noise(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_mezzotint(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, mezzotint(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_diffuse(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, diffuse(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_trace_contour(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, trace_contour(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_pointillize(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, pointillize(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_motion(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, motion(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_tiles(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, tiles(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_wind(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, wind(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_smart_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, smart_blur(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_radial_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, radial_blur(centre_of(p)));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_fibers(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, fibers(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_lens_flare(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, lens_flare(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_lighting(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, lighting(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_displace(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, displace(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_spin_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, spin_blur(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_path_blur(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, path_blur(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_facet(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, facet(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_color_halftone(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, color_halftone(p));
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_copy(@builtin(global_invocation_id) gid: vec3<u32>) {
    if inside_canvas(gid) {
        let p = vec2<i32>(gid.xy);
        store(p, texel(p));
    }
}
