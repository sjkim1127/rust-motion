// The scene's Matte filter, as the CPU computes it: the mean colour of the
// pixels on the border of the canvas is taken as the background, and each pixel
// keeps the alpha that its distance from that colour earns.
//
// `values` is `[kind, threshold distance]`.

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
// The sums of the premultiplied red, green and blue of the border pixels.
@group(0) @binding(4) var<storage, read_write> sums: array<atomic<u32>>;

// Adds the pixels of one column of the top and bottom rows and of one row of
// the left and right columns. Corners are counted once, by the rows.
@compute @workgroup_size(64, 1, 1)
fn cs_border(@builtin(global_invocation_id) gid: vec3<u32>) {
    let at = i32(gid.x);
    let last = vec2<i32>(i32(size.width), i32(size.height)) - 1;
    var sum = vec3<u32>(0u);
    if at <= last.x {
        sum += premultiplied(vec2<i32>(at, 0));
        sum += premultiplied(vec2<i32>(at, last.y));
    }
    if at > 0 && at < last.y {
        sum += premultiplied(vec2<i32>(0, at));
        sum += premultiplied(vec2<i32>(last.x, at));
    }
    atomicAdd(&sums[0], sum.r);
    atomicAdd(&sums[1], sum.g);
    atomicAdd(&sums[2], sum.b);
}

fn premultiplied(p: vec2<i32>) -> vec3<u32> {
    return vec3<u32>(floor(textureLoad(src_tex, p, 0).rgb * 255.0 + 0.5));
}

@compute @workgroup_size(8, 8, 1)
fn cs_apply(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let count = 2u * size.width + 2u * max(size.height, 2u) - 4u;
    let background = vec3<f32>(
        f32(atomicLoad(&sums[0])),
        f32(atomicLoad(&sums[1])),
        f32(atomicLoad(&sums[2])),
    ) / f32(count);
    let bytes = floor(textureLoad(src_tex, p, 0) * 255.0 + 0.5);
    let distance = length(bytes.rgb - background);
    let threshold = values[1];
    var matte = 255.0;
    if distance < threshold * 0.5 {
        matte = 0.0;
    } else if distance <= threshold * 1.5 {
        let t = (distance - threshold * 0.5) / max(threshold, 1.0);
        matte = min(floor(t * 255.0 + 0.5), 255.0);
    }
    let alpha = min(floor(bytes.a * (matte / 255.0) + 0.5), 255.0);
    var rgb = vec3<f32>(0.0);
    if bytes.a > 0.0 {
        rgb = min(floor(bytes.rgb * (1.0 / bytes.a) * alpha + 0.5), vec3<f32>(255.0));
    }
    textureStore(dst_tex, p, vec4<f32>(rgb, alpha) / 255.0);
}
