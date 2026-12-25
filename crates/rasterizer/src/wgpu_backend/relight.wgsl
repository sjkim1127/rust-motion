// Relight (see `render_ir::photo_ops`), as `rust_motion_algo` computes it: the
// lightness of the layer, blurred, is read as a height field and lit by a lamp.
//
// The lamp samples the field a step beyond each edge of the canvas, where the
// layer repeats its edge, so the field is that much wider than the canvas all
// around. `values` is `[reach, weights[2 * reach + 1], step, direction x, y, z,
// colour r, g, b, ambient, intensity]`.

struct Size {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
};

// The layer, or the rows of the field, or the field.
@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var sums_out: texture_storage_2d<rgba32float, write>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> size: Size;
@group(0) @binding(3) var<storage, read> values: array<f32>;
// The layer, for the last pass.
@group(0) @binding(4) var layer_tex: texture_2d<f32>;

// Where the settings after the weights begin.
fn settings_at() -> u32 {
    return 2u * u32(values[0]) + 3u;
}

// How far the field reaches beyond the canvas: the step, unless the texture
// that holds it could not be that wide.
fn margin() -> i32 {
    return (i32(textureDimensions(src_tex).x) - i32(size.width)) / 2;
}

// The straight-colour pixel of the layer's texel, as the CPU filter reads it.
fn straight_of(texel: vec4<f32>) -> vec4<f32> {
    let bytes = floor(texel * 255.0 + 0.5);
    var rgb = bytes.rgb;
    if bytes.a == 0.0 {
        rgb = vec3<f32>(0.0);
    } else if bytes.a < 255.0 {
        rgb = min(floor(bytes.rgb * (255.0 / bytes.a) + 0.5), vec3<f32>(255.0));
    }
    return vec4<f32>(rgb, bytes.a) / 255.0;
}

// The lightness of the pixel and whether it counts: transparent ones are left
// out of the blur.
fn height_of(p: vec2<i32>) -> vec2<f32> {
    let pixel = straight_of(textureLoad(src_tex, p, 0));
    if pixel.a <= 0.0 {
        return vec2<f32>(0.0);
    }
    return vec2<f32>(0.2126 * pixel.r + 0.7152 * pixel.g + 0.0722 * pixel.b, 1.0);
}

// Blurs the heights along the rows. The output is wider than the layer by the
// margin on each side.
@compute @workgroup_size(8, 8, 1)
fn cs_rows(@builtin(global_invocation_id) gid: vec3<u32>) {
    let extent = textureDimensions(sums_out);
    if gid.x >= extent.x || gid.y >= extent.y {
        return;
    }
    let x = i32(gid.x) - (i32(extent.x) - i32(size.width)) / 2;
    let reach = i32(values[0]);
    let last = i32(size.width) - 1;
    var sum = vec2<f32>(0.0);
    for (var i = -reach; i <= reach; i++) {
        let q = vec2<i32>(clamp(x + i, 0, last), i32(gid.y));
        sum += height_of(q) * values[u32(1 + reach + i)];
    }
    textureStore(sums_out, vec2<i32>(gid.xy), vec4<f32>(sum, 0.0, 0.0));
}

// Blurs the rows down the columns and divides by the weight of what counted.
@compute @workgroup_size(8, 8, 1)
fn cs_columns(@builtin(global_invocation_id) gid: vec3<u32>) {
    let extent = textureDimensions(sums_out);
    if gid.x >= extent.x || gid.y >= extent.y {
        return;
    }
    let y = i32(gid.y) - (i32(extent.y) - i32(size.height)) / 2;
    let reach = i32(values[0]);
    let last = i32(size.height) - 1;
    var sum = vec2<f32>(0.0);
    for (var i = -reach; i <= reach; i++) {
        let q = vec2<i32>(i32(gid.x), clamp(y + i, 0, last));
        sum += textureLoad(src_tex, q, 0).xy * values[u32(1 + reach + i)];
    }
    var field = 0.5;
    if sum.y > 1e-6 {
        field = sum.x / sum.y;
    }
    textureStore(sums_out, vec2<i32>(gid.xy), vec4<f32>(field, 0.0, 0.0, 0.0));
}

// The blurred height at `p`, in canvas coordinates.
fn height_at(p: vec2<i32>) -> f32 {
    let extent = vec2<i32>(textureDimensions(src_tex));
    let pad = (extent - vec2<i32>(i32(size.width), i32(size.height))) / 2;
    let q = clamp(p + pad, vec2<i32>(0), extent - 1);
    return textureLoad(src_tex, q, 0).x;
}

@compute @workgroup_size(8, 8, 1)
fn cs_shade(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    var pixel = straight_of(textureLoad(layer_tex, p, 0));
    if pixel.a > 0.0 {
        let at = settings_at();
        let step = i32(values[at - 1u]);
        let height = max(height_at(p), 0.04);
        let nx = (height_at(p - vec2<i32>(step, 0)) - height_at(p + vec2<i32>(step, 0))) * 2.0;
        let ny = (height_at(p - vec2<i32>(0, step)) - height_at(p + vec2<i32>(0, step))) * 2.0;
        let normal = normalize(vec3<f32>(nx, ny, 1.0));
        let direction = vec3<f32>(values[at], values[at + 1u], values[at + 2u]);
        let colour = vec3<f32>(values[at + 3u], values[at + 4u], values[at + 5u]);
        let shade = values[at + 6u] + values[at + 7u] * max(dot(normal, direction), 0.0);
        pixel = vec4<f32>(pixel.rgb / height * shade * colour, pixel.a);
    }
    // Quantize the straight result like the CPU surface, then premultiply in
    // integers.
    let q = vec4<u32>(floor(clamp(pixel, vec4<f32>(0.0), vec4<f32>(1.0)) * 255.0 + 0.5));
    let rgb = (q.rgb * q.a + vec3<u32>(127u)) / 255u;
    textureStore(dst_tex, p, vec4<f32>(vec3<f32>(rgb), f32(q.a)) / 255.0);
}
