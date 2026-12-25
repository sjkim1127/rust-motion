// Shape Blur (see `render_ir::photo_ops`): the mean of the premultiplied pixels
// under a shape, as `rust_motion_algo` computes it. The first pass sums every
// row from its left end; the second takes each of the shape's rows as the
// difference of two of those sums. Pixels outside the canvas repeat its edge.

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
// `[kind, span count, sample count, (dy, first dx, last dx)...]`.
@group(0) @binding(3) var<storage, read> values: array<f32>;

// The pixel at `p` as `(straight colour × alpha, alpha)` in bytes.
fn weighted(p: vec2<i32>) -> vec4<u32> {
    let bytes = floor(textureLoad(src_tex, p, 0) * 255.0 + 0.5);
    let a = u32(bytes.a);
    if a == 0u {
        return vec4<u32>(0u);
    }
    var straight = bytes.rgb;
    if a != 255u {
        straight = min(floor(bytes.rgb * (255.0 / bytes.a) + 0.5), vec3<f32>(255.0));
    }
    return vec4<u32>(vec3<u32>(straight) * a, a);
}

// A 16-bit row sum holds the widest texture: 65 536 × 255 × 255 < 2^32.
@compute @workgroup_size(16, 1, 1)
fn cs_sums(@builtin(global_invocation_id) gid: vec3<u32>) {
    let y = i32(gid.x);
    if gid.x >= size.height {
        return;
    }
    var sum = vec4<u32>(0u);
    for (var x = 0; x < i32(size.width); x++) {
        sum += weighted(vec2<i32>(x, y));
        textureStore(sums_out, vec2<i32>(x, y), sum);
    }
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
        sum += textureLoad(sums_tex, vec2<i32>(0, y), 0) * u32(min(-lo, count));
    }
    if hi > last {
        var edge = textureLoad(sums_tex, vec2<i32>(last, y), 0);
        if last > 0 {
            edge -= textureLoad(sums_tex, vec2<i32>(last - 1, y), 0);
        }
        sum += edge * u32(min(hi - last, count));
    }
    return sum;
}

@compute @workgroup_size(8, 8, 1)
fn cs_gather(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let bottom = i32(size.height) - 1;
    let spans = u32(values[1]);
    var sum = vec4<f32>(0.0);
    for (var i = 0u; i < spans; i++) {
        let at = 3u + 3u * i;
        let y = clamp(p.y + i32(values[at]), 0, bottom);
        sum += vec4<f32>(row_sum(y, p.x + i32(values[at + 1u]), p.x + i32(values[at + 2u])));
    }
    // Straight colour is the ratio of the sums; alpha is their mean.
    var q = vec4<u32>(0u);
    if sum.a > 0.0 {
        let rgb = min(floor(sum.rgb / sum.a + vec3<f32>(0.5)), vec3<f32>(255.0));
        let a = min(floor(sum.a / values[2] + 0.5), 255.0);
        q = vec4<u32>(vec3<u32>(rgb), u32(a));
    }
    let rgb = (q.rgb * q.a + vec3<u32>(127u)) / 255u;
    textureStore(dst_tex, p, vec4<f32>(vec3<f32>(rgb), f32(q.a)) / 255.0);
}
