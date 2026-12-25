// Oil Paint (see `render_ir::photo_ops`), as `rust_motion_algo` computes it: the
// structure tensor of the lightness gives a field of stroke directions, colour
// is smeared along it, and the same walk over white noise gives the bristles,
// which are lit together with the smeared lightness.
//
// Strokes, blurs and the lamp read past the edges of the canvas, which repeats
// its edge there, so every pass before the last works on a wider domain.
//
// The settings are `[kind, clean sigma, tensor sigma, step length, steps, lighting,
// light x, y, z, half x, y, z, bristle height, shine, highlight of a flat,
// halo, tile, 0]` and every byte / 255; those of a box blur `[radius, 0]`.
//
// Where the content is symmetric, as at the corners of a rectangle, whether a
// stroke turns back hangs on the last bit of the tensor. So everything up to the
// positions of the strokes is rounded as the CPU rounds it: each box blur on
// its own, square roots and quotients correctly, and the walk one `f32`
// addition at a time in the coordinates of the window that the CPU reads for
// each tile.

struct Size {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var out_tex: texture_storage_2d<rgba32float, write>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> size: Size;
@group(0) @binding(3) var<storage, read> values: array<f32>;
// The second input: the stroke directions, or the layer for the last pass.
@group(0) @binding(4) var other_tex: texture_2d<f32>;

const DIAGONAL: f32 = 0.70710677;

// Returns `x` as a value the compiler cannot see through, so the operation
// that produced it stays one correctly rounded `f32` operation. `zero` is a
// zero that is only known when the shader runs.
fn exact(x: f32, zero: u32) -> f32 {
    return bitcast<f32>(bitcast<u32>(x) ^ zero);
}

fn exact4(x: vec4<f32>, zero: u32) -> vec4<f32> {
    return bitcast<vec4<f32>>(bitcast<vec4<u32>>(x) ^ vec4<u32>(zero));
}

// What the rounding of `a * b` to `p` lost, from the halves of `a` and `b`,
// whose products are exact.
fn product_error(a: f32, b: f32, p: f32, zero: u32) -> f32 {
    let ca = exact(4097.0 * a, zero);
    let ah = exact(ca - exact(ca - a, zero), zero);
    let al = exact(a - ah, zero);
    let cb = exact(4097.0 * b, zero);
    let bh = exact(cb - exact(cb - b, zero), zero);
    let bl = exact(b - bh, zero);
    let high = exact(exact(ah * bh, zero) - p, zero);
    let middle = exact(exact(high + exact(ah * bl, zero), zero) + exact(al * bh, zero), zero);
    return exact(middle + exact(al * bl, zero), zero);
}

// `(a + more) / b`, correctly rounded, where `more` is a small part of `a`.
fn divide(a: f32, more: f32, b: f32, zero: u32) -> f32 {
    let q = exact(a / b, zero);
    let p = exact(q * b, zero);
    let rest = exact(exact(a - p, zero) - product_error(q, b, p, zero), zero);
    return exact(q + exact(exact(rest + more, zero) / b, zero), zero);
}

fn square_root(x: f32, zero: u32) -> f32 {
    let s = sqrt(x);
    if !(s > 0.0) {
        return 0.0;
    }
    let p = exact(s * s, zero);
    let rest = exact(exact(x - p, zero) - product_error(s, s, p, zero), zero);
    return exact(s + exact(rest / exact(2.0 * s, zero), zero), zero);
}

fn outside(gid: vec3<u32>) -> bool {
    let extent = textureDimensions(out_tex);
    return gid.x >= extent.x || gid.y >= extent.y;
}

// How far the domain reaches beyond the canvas on each side.
fn margin(extent: vec2<u32>) -> vec2<i32> {
    return (vec2<i32>(extent) - vec2<i32>(i32(size.width), i32(size.height))) / 2;
}

// The `f32` that the CPU reads a byte as.
fn unit(byte: f32) -> f32 {
    return values[18u + u32(byte)];
}

// The premultiplied layer, from its straight colour as the CPU reads it.
@compute @workgroup_size(8, 8, 1)
fn cs_premultiplied(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let zero = bitcast<u32>(values[17]);
    let limit = vec2<i32>(i32(size.width), i32(size.height)) - 1;
    let at = vec2<i32>(gid.xy) - margin(textureDimensions(out_tex));
    let bytes = floor(textureLoad(src_tex, clamp(at, vec2<i32>(0), limit), 0) * 255.0 + 0.5);
    var rgb = bytes.rgb;
    if bytes.a == 0.0 {
        rgb = vec3<f32>(0.0);
    } else if bytes.a < 255.0 {
        rgb = min(floor(bytes.rgb * (255.0 / bytes.a) + 0.5), vec3<f32>(255.0));
    }
    let alpha = unit(bytes.a);
    let straight = vec4<f32>(unit(rgb.r), unit(rgb.g), unit(rgb.b), 1.0);
    textureStore(out_tex, vec2<i32>(gid.xy), exact4(straight * alpha, zero));
}

// The mean of the `2 * values[0] + 1` texels around `p` along `step`, which
// repeats the edges. The CPU sums in `f64`: here each sum keeps what rounding
// takes from it, and the quotient is rounded once.
fn box_mean(p: vec2<i32>, step: vec2<i32>) -> vec4<f32> {
    let zero = bitcast<u32>(values[1]);
    let reach = i32(values[0]);
    let last = vec2<i32>(textureDimensions(src_tex)) - 1;
    var sum = vec4<f32>(0.0);
    var lost = vec4<f32>(0.0);
    for (var i = -reach; i <= reach; i++) {
        let v = textureLoad(src_tex, clamp(p + step * i, vec2<i32>(0), last), 0);
        let s = exact4(sum + v, zero);
        let part = exact4(s - sum, zero);
        let kept = exact4(sum - exact4(s - part, zero), zero);
        lost = exact4(lost + exact4(kept + exact4(v - part, zero), zero), zero);
        sum = s;
    }
    let count = f32(2 * reach + 1);
    return vec4<f32>(
        divide(sum.x, lost.x, count, zero),
        divide(sum.y, lost.y, count, zero),
        divide(sum.z, lost.z, count, zero),
        divide(sum.w, lost.w, count, zero),
    );
}

@compute @workgroup_size(8, 8, 1)
fn cs_box_rows(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let p = vec2<i32>(gid.xy);
    textureStore(out_tex, p, box_mean(p, vec2<i32>(1, 0)));
}

@compute @workgroup_size(8, 8, 1)
fn cs_box_columns(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let p = vec2<i32>(gid.xy);
    textureStore(out_tex, p, box_mean(p, vec2<i32>(0, 1)));
}

fn lightness(p: vec2<i32>) -> f32 {
    let zero = bitcast<u32>(values[17]);
    let c = textureLoad(src_tex, p, 0);
    return divide(exact(exact(c.r + c.g, zero) + c.b, zero), 0.0, 3.0, zero);
}

// One side of a Sobel window: `a + 2 b + c`.
fn side(a: f32, b: f32, c: f32, zero: u32) -> f32 {
    return exact(exact(a + exact(2.0 * b, zero), zero) + c, zero);
}

// The products of the gradient of the lightness, zero along the border.
@compute @workgroup_size(8, 8, 1)
fn cs_tensor(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let p = vec2<i32>(gid.xy);
    var products = vec4<f32>(0.0);
    if all(p > vec2<i32>(0)) && all(p + 1 < vec2<i32>(textureDimensions(out_tex))) {
        let nw = lightness(p + vec2<i32>(-1, -1));
        let n = lightness(p + vec2<i32>(0, -1));
        let ne = lightness(p + vec2<i32>(1, -1));
        let w = lightness(p + vec2<i32>(-1, 0));
        let e = lightness(p + vec2<i32>(1, 0));
        let sw = lightness(p + vec2<i32>(-1, 1));
        let s = lightness(p + vec2<i32>(0, 1));
        let se = lightness(p + vec2<i32>(1, 1));
        let zero = bitcast<u32>(values[17]);
        let gx = exact(side(ne, e, se, zero) - side(nw, w, sw, zero), zero);
        let gy = exact(side(sw, s, se, zero) - side(nw, n, ne, zero), zero);
        products = exact4(vec4<f32>(gx * gx, gx * gy, gy * gy, 0.0), zero);
    }
    textureStore(out_tex, p, products);
}

// The direction along the edges: the minor eigenvector of the tensor, or a
// diagonal where there is none.
@compute @workgroup_size(8, 8, 1)
fn cs_tangent(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let zero = bitcast<u32>(values[17]);
    let p = vec2<i32>(gid.xy);
    let t = textureLoad(src_tex, p, 0);
    let spread = exact(t.x - t.z, zero);
    let cross = exact(exact(4.0 * t.y, zero) * t.y, zero);
    let root = square_root(exact(exact(spread * spread, zero) + cross, zero), zero);
    let trace = exact(t.x + t.z, zero);
    let major = exact(0.5 * exact(trace + root, zero), zero);
    let along = vec2<f32>(exact(major - t.x, zero), -t.y);
    let squares = exact(exact(along.x * along.x, zero) + exact(along.y * along.y, zero), zero);
    let length_of = square_root(squares, zero);
    var direction = vec2<f32>(DIAGONAL, DIAGONAL);
    if length_of >= 1e-6 && exact(major - exact(trace - major, zero), zero) >= 1e-6 {
        direction = vec2<f32>(
            divide(along.x, 0.0, length_of, zero),
            divide(along.y, 0.0, length_of, zero),
        );
    }
    textureStore(out_tex, p, vec4<f32>(direction, 0.0, 0.0));
}

fn hash01(x: i32, y: i32) -> f32 {
    var h = (bitcast<u32>(x) * 0x8da6b343u) ^ (bitcast<u32>(y) * 0xd8163841u)
        ^ 0x5467ad99u; // 71 × 0xcb1ab31f, the bristles' channel
    h ^= h >> 16u;
    h *= 0x7feb352du;
    h ^= h >> 15u;
    h *= 0x846ca68bu;
    h ^= h >> 16u;
    return f32(h >> 8u) / 16777216.0;
}

// Where the window of a tile lies: add `canvas` to its coordinates for those of
// the canvas, and `domain` for those of the domain.
struct Window {
    canvas: vec2<i32>,
    domain: vec2<i32>,
};

// The nearest whole numbers to positive `q`, halves upward.
fn rounded(q: vec2<f32>) -> vec2<f32> {
    return floor(q) + step(vec2<f32>(0.5), q - floor(q));
}

// The noise of the pixel nearest to `q`, halves away from zero.
fn noise_at(q: vec2<f32>, window: Window) -> f32 {
    let nearest = vec2<i32>(sign(q) * rounded(abs(q))) + window.canvas;
    return hash01(nearest.x, nearest.y);
}

// The bilinear sample at `q` of a window.
fn sampled(q: vec2<f32>, window: Window) -> vec4<f32> {
    let last = vec2<i32>(textureDimensions(src_tex)) - 1;
    let low = vec2<i32>(floor(q));
    let f = q - floor(q);
    let a = clamp(low + window.domain, vec2<i32>(0), last);
    let b = clamp(low + 1 + window.domain, vec2<i32>(0), last);
    return textureLoad(src_tex, a, 0) * ((1.0 - f.x) * (1.0 - f.y))
        + textureLoad(src_tex, vec2<i32>(b.x, a.y), 0) * (f.x * (1.0 - f.y))
        + textureLoad(src_tex, vec2<i32>(a.x, b.y), 0) * ((1.0 - f.x) * f.y)
        + textureLoad(src_tex, b, 0) * (f.x * f.y);
}

// The straight colour smeared along the strokes, and the height of the paint.
@compute @workgroup_size(8, 8, 1)
fn cs_strokes(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let beyond = margin(textureDimensions(out_tex));
    let at = p - beyond;
    let limit = vec2<i32>(i32(size.width), i32(size.height));
    // The lamp reads one pixel beyond the canvas.
    if any(at < vec2<i32>(-1)) || any(at > limit) {
        return;
    }
    let step = values[3];
    let steps = i32(values[4]);
    let halo = i32(values[15]);
    let tile = i32(values[16]);
    let canvas = clamp(at, vec2<i32>(0), limit - 1) / tile * tile - halo;
    let window = Window(canvas, canvas + beyond);
    let start = vec2<f32>(at - canvas);
    let zero = bitcast<u32>(values[17]);
    var sum = sampled(start, window);
    var weights = 1.0;
    var noise = noise_at(start, window);
    let last = vec2<i32>(textureDimensions(out_tex)) - 1;
    for (var way = 0; way < 2; way++) {
        var q = start;
        var last_direction = vec2<f32>(0.0);
        for (var k = 1; k <= steps; k++) {
            let near = vec2<i32>(rounded(q)) + window.domain;
            var direction = textureLoad(other_tex, clamp(near, vec2<i32>(0), last), 0).xy;
            if k == 1 {
                if way == 1 {
                    direction = -direction;
                }
            } else if exact(direction.x * last_direction.x, zero)
                + exact(direction.y * last_direction.y, zero) < 0.0
            {
                direction = -direction;
            }
            last_direction = direction;
            q.x = exact(q.x + exact(direction.x * step, zero), zero);
            q.y = exact(q.y + exact(direction.y * step, zero), zero);
            let weight = 1.0 - f32(k) / f32(steps + 1);
            sum += sampled(q, window) * weight;
            weights += weight;
            noise += weight * noise_at(q, window);
        }
    }
    let mean = sum / weights;
    var colour = vec3<f32>(0.0);
    if mean.a > 1e-7 {
        colour = mean.rgb / mean.a;
    }
    let height = (mean.r + mean.g + mean.b) / 3.0 * 2.0 + (noise / weights - 0.5) * values[12] * 6.0;
    textureStore(out_tex, p, vec4<f32>(colour, height));
}

// The paint lit from the lamp, with the coverage of the layer.
@compute @workgroup_size(8, 8, 1)
fn cs_finish(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let at = p + margin(textureDimensions(src_tex));
    var colour = textureLoad(src_tex, at, 0).rgb;
    let alpha = floor(textureLoad(other_tex, p, 0).a * 255.0 + 0.5);
    if values[5] > 0.5 {
        let hx = textureLoad(src_tex, at + vec2<i32>(1, 0), 0).a
            - textureLoad(src_tex, at - vec2<i32>(1, 0), 0).a;
        let hy = textureLoad(src_tex, at + vec2<i32>(0, 1), 0).a
            - textureLoad(src_tex, at - vec2<i32>(0, 1), 0).a;
        let normal = vec2<f32>(-hx * 0.5, -hy * 0.5);
        let m = sqrt(normal.x * normal.x + normal.y * normal.y + 1.0);
        let light = vec3<f32>(values[6], values[7], values[8]);
        let half = vec3<f32>(values[9], values[10], values[11]);
        let towards = dot(vec3<f32>(normal, 1.0), light) / m;
        let mirrored = max(dot(vec3<f32>(normal, 1.0), half) / m, 1e-8);
        let shade = 1.0 + (towards - light.z) * 1.2;
        let highlight = values[13] * max(pow(mirrored, 40.0) - values[14], 0.0) * 0.8;
        colour = colour * shade + highlight;
    }
    let q = vec3<u32>(clamp(floor(colour * 255.0 + 0.5), vec3<f32>(0.0), vec3<f32>(255.0)));
    let a = u32(alpha);
    let rgb = (q * a + vec3<u32>(127u)) / 255u;
    textureStore(dst_tex, p, vec4<f32>(vec3<f32>(rgb), alpha) / 255.0);
}
