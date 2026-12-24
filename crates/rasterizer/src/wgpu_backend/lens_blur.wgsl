// Lens Blur (see `render_ir::photo_ops`), as `rust_motion_algo` computes it:
// highlights are brightened, then each pixel takes the mean of the pixels under
// an iris-shaped kernel, whose radius may follow the depth. Pixels outside the
// canvas repeat its edge.
//
// The first pass sums every row from its left end; the second takes each row of
// the kernel as the difference of two of those sums. `values` is `[kind, flags,
// focal distance, boost, threshold, noise amount, seed halves]`, then for each
// of the nine levels the first of its spans, their number and their sample
// count, then the spans.

struct Size {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
};

// The layer for the first pass, the row sums for the second.
@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(0) var sums_tex: texture_2d<u32>;
@group(0) @binding(1) var sums_out: texture_storage_2d<rgba32uint, write>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> size: Size;
@group(0) @binding(3) var<storage, read> values: array<f32>;

// What 1.0 is in the sums. A brightened channel reaches 5, and a row of a
// kernel is at most 201 pixels, so its sum stays below 2^32. The sums along a
// row may wrap around, which the differences of two of them undo.
const ONE: f32 = 4194304.0;

const LEVELS: u32 = 8u;

fn flag(bit: u32) -> bool {
    return (u32(values[1]) & bit) != 0u;
}

// The premultiplied pixel at `p`, its highlights brightened.
fn brightened(p: vec2<i32>) -> vec4<f32> {
    let bytes = floor(textureLoad(src_tex, p, 0) * 255.0 + 0.5);
    let a = bytes.a / 255.0;
    if a <= 0.0 {
        return vec4<f32>(0.0);
    }
    var straight = bytes.rgb;
    if bytes.a < 255.0 {
        straight = min(floor(bytes.rgb * (255.0 / bytes.a) + 0.5), vec3<f32>(255.0));
    }
    var colour = straight / 255.0 * a;
    let boost = values[3];
    if boost > 0.0 {
        let light = dot(colour / a, vec3<f32>(0.299, 0.587, 0.114));
        let t = clamp((light - values[4]) / 0.02, 0.0, 1.0);
        colour *= 1.0 + boost * (t * t * (3.0 - 2.0 * t));
    }
    return vec4<f32>(colour, a);
}

@compute @workgroup_size(16, 1, 1)
fn cs_sums(@builtin(global_invocation_id) gid: vec3<u32>) {
    let y = i32(gid.x);
    if gid.x >= size.height {
        return;
    }
    var sum = vec4<u32>(0u);
    for (var x = 0; x < i32(size.width); x++) {
        sum += vec4<u32>(floor(brightened(vec2<i32>(x, y)) * ONE + 0.5));
        textureStore(sums_out, vec2<i32>(x, y), sum);
    }
}

// The pixel at `x` of row `y`, in sums.
fn pixel_sum(y: i32, x: i32) -> vec4<u32> {
    var sum = textureLoad(sums_tex, vec2<i32>(x, y), 0);
    if x > 0 {
        sum -= textureLoad(sums_tex, vec2<i32>(x - 1, y), 0);
    }
    return sum;
}

// The sum of the pixels `lo..=hi` of row `y`, of which some may lie outside.
fn row_sum(y: i32, lo: i32, hi: i32) -> vec4<u32> {
    let last = i32(size.width) - 1;
    let first = max(lo, 0);
    let to = min(hi, last);
    var sum = vec4<u32>(0u);
    if first <= to {
        sum = textureLoad(sums_tex, vec2<i32>(to, y), 0);
        if first > 0 {
            sum -= textureLoad(sums_tex, vec2<i32>(first - 1, y), 0);
        }
    }
    let count = hi - lo + 1;
    if lo < 0 {
        sum += pixel_sum(y, 0) * u32(min(-lo, count));
    }
    if hi > last {
        sum += pixel_sum(y, last) * u32(min(hi - last, count));
    }
    return sum;
}

// The mean of the pixels under the kernel of `level`, at `p`.
fn kernel_mean(p: vec2<i32>, level: u32) -> vec4<f32> {
    let header = 8u + 3u * level;
    let first = u32(values[header]);
    let spans = u32(values[header + 1u]);
    let bottom = i32(size.height) - 1;
    var sum = vec4<f32>(0.0);
    for (var i = 0u; i < spans; i++) {
        let at = first + 3u * i;
        let y = clamp(p.y + i32(values[at]), 0, bottom);
        sum += vec4<f32>(row_sum(y, p.x + i32(values[at + 1u]), p.x + i32(values[at + 2u])));
    }
    return sum / (values[header + 2u] * ONE);
}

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

// The grain added to channel `c` of the pixel at `p`.
fn grain(p: vec2<i32>, c: u32) -> f32 {
    let seed = u32(values[6]) | (u32(values[7]) << 16u);
    let channel = select(c, 0u, flag(8u));
    let amount = values[5];
    if flag(4u) {
        let u1 = max(hash01(p.x, p.y, channel * 2u + 301u, seed), 1e-7);
        let u2 = hash01(p.x, p.y, channel * 2u + 302u, seed);
        // The angle is brought into the range where `cos` is accurate.
        var turn = u2;
        if turn > 0.5 {
            turn -= 1.0;
        }
        return sqrt(-2.0 * log(u1)) * cos(6.2831855 * turn) * amount * 0.5;
    }
    return (hash01(p.x, p.y, channel + 200u, seed) - 0.5) * 2.0 * amount;
}

@compute @workgroup_size(8, 8, 1)
fn cs_gather(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    var level = f32(LEVELS);
    if flag(1u) {
        // The alpha of the pixel, as a byte again.
        var depth = floor(f32(pixel_sum(p.y, p.x).a) * (255.0 / ONE) + 0.5) / 255.0;
        if flag(2u) {
            depth = 1.0 - depth;
        }
        level = min(abs(depth - values[2]) * f32(LEVELS), f32(LEVELS));
    }
    let low = u32(floor(level));
    let between = level - f32(low);
    var mean = kernel_mean(p, low);
    if between > 1e-4 && low < LEVELS {
        mean += (kernel_mean(p, low + 1u) - mean) * between;
    }
    let alpha = mean.a;
    var colour = vec3<f32>(0.0);
    if alpha > 1e-7 {
        colour = mean.rgb / alpha;
    }
    if values[5] > 0.0 && alpha > 0.0 {
        colour += vec3<f32>(grain(p, 0u), grain(p, 1u), grain(p, 2u));
    }
    let straight = vec4<f32>(colour, alpha);
    let q = vec4<u32>(clamp(floor(straight * 255.0 + 0.5), vec4<f32>(0.0), vec4<f32>(255.0)));
    let rgb = (q.rgb * q.a + vec3<u32>(127u)) / 255u;
    textureStore(dst_tex, p, vec4<f32>(vec3<f32>(rgb), f32(q.a)) / 255.0);
}
