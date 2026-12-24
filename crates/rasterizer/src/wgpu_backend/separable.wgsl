// Filters in two passes: along the rows into a float texture, then down the
// columns.
//
// The blurs use the weights of `rust_motion_algo::blur_weights`, and samples
// beyond the canvas repeat its edge: `values` is
// `[kind, reach, weights[2 * reach + 1], sums[2 * reach + 2]]`, where `sums[i]`
// is the total of the weights before `weights[i]`.
//
// Mosaic averages square cells laid from the top left corner: `values` is
// `[kind, cell]`.

struct Size {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var rows_tex: texture_storage_2d<rgba32float, write>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> size: Size;
@group(0) @binding(3) var<storage, read> values: array<f32>;

// The premultiplied form of the straight-colour pixel the CPU filter reads.
fn premultiplied(p: vec2<i32>) -> vec4<f32> {
    let bytes = floor(textureLoad(src_tex, p, 0) * 255.0 + 0.5);
    var straight = bytes.rgb;
    if bytes.a == 0.0 {
        straight = vec3<f32>(0.0);
    } else if bytes.a < 255.0 {
        straight = min(floor(bytes.rgb * (255.0 / bytes.a) + 0.5), vec3<f32>(255.0));
    }
    let alpha = bytes.a / 255.0;
    return vec4<f32>(straight / 255.0 * alpha, alpha);
}

// The weighted sum along `step` of the line through `p`, which has `length`
// texels. Weights that fall beyond either end go to that end, so the work
// never exceeds the length of the line.
fn convolve(p: vec2<i32>, step: vec2<i32>, length: i32, premultiply: bool) -> vec4<f32> {
    let reach = i32(values[1]);
    let weights = 2;
    let sums = weights + 2 * reach + 1;
    let at = dot(p, step);
    let low = max(-reach, -at);
    let high = min(reach, length - 1 - at);
    var total = vec4<f32>(0.0);
    for (var i = low; i <= high; i++) {
        let q = p + step * i;
        var sample: vec4<f32>;
        if premultiply {
            sample = premultiplied(q);
        } else {
            sample = textureLoad(src_tex, q, 0);
        }
        total += sample * values[u32(weights + reach + i)];
    }
    let before = values[u32(sums + reach + low)];
    let after = values[u32(sums + 2 * reach + 1)] - values[u32(sums + reach + high + 1)];
    if before > 0.0 {
        let q = p - step * at;
        if premultiply {
            total += premultiplied(q) * before;
        } else {
            total += textureLoad(src_tex, q, 0) * before;
        }
    }
    if after > 0.0 {
        let q = p + step * (length - 1 - at);
        if premultiply {
            total += premultiplied(q) * after;
        } else {
            total += textureLoad(src_tex, q, 0) * after;
        }
    }
    return total;
}

@compute @workgroup_size(8, 8, 1)
fn cs_rows(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    textureStore(rows_tex, p, convolve(p, vec2<i32>(1, 0), i32(size.width), true));
}

// Unpremultiplies a mean, quantizes it like the CPU surface and premultiplies
// it again in integers.
fn store_mean(p: vec2<i32>, sum: vec4<f32>) {
    var color = vec3<f32>(0.0);
    if sum.a > 1e-7 {
        color = sum.rgb / sum.a;
    }
    let straight = clamp(vec4<f32>(color, sum.a), vec4<f32>(0.0), vec4<f32>(1.0));
    let q = vec4<u32>(floor(straight * 255.0 + 0.5));
    let rgb = (q.rgb * q.a + vec3<u32>(127u)) / 255u;
    textureStore(dst_tex, p, vec4<f32>(vec3<f32>(rgb), f32(q.a)) / 255.0);
}

// The part of the cell holding `at` that lies on a line of `length` texels.
fn cell_of(at: i32, length: i32) -> vec2<i32> {
    let cell = i32(values[1]);
    let start = at / cell * cell;
    return vec2<i32>(start, min(start + cell, length));
}

@compute @workgroup_size(8, 8, 1)
fn cs_cell_rows(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let span = cell_of(p.x, i32(size.width));
    var sum = vec4<f32>(0.0);
    for (var x = span.x; x < span.y; x++) {
        sum += premultiplied(vec2<i32>(x, p.y));
    }
    textureStore(rows_tex, p, sum / f32(span.y - span.x));
}

@compute @workgroup_size(8, 8, 1)
fn cs_cell_columns(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let span = cell_of(p.y, i32(size.height));
    var sum = vec4<f32>(0.0);
    for (var y = span.x; y < span.y; y++) {
        sum += textureLoad(src_tex, vec2<i32>(p.x, y), 0);
    }
    store_mean(p, sum / f32(span.y - span.x));
}

@compute @workgroup_size(8, 8, 1)
fn cs_columns(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    store_mean(p, convolve(p, vec2<i32>(0, 1), i32(size.height), false));
}
