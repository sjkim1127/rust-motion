// Reduce Noise (see `render_ir::photo_ops`), as `rust_motion_algo` computes it:
// the layer is split into lightness and two colour differences, which guided
// filters (He, Sun and Tang, ECCV 2010) smooth.
//
// The boxes of the guided filters run one after another and repeat the edges
// they reach, so every pass works on a domain that extends past the canvas as
// far as the CPU pads it.
//
// The blurring passes read `[reach, weights[2 * reach + 1]]`; the others the
// settings `[kind, luminance blend, regulariser, radius, colour blend,
// regulariser, radius, sharpening, deblock]`.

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
@group(0) @binding(4) var other_tex: texture_2d<f32>;

fn outside(gid: vec3<u32>) -> bool {
    let extent = textureDimensions(out_tex);
    return gid.x >= extent.x || gid.y >= extent.y;
}

// The canvas pixel that the domain's `p` stands for, before clamping.
fn canvas_at(p: vec2<i32>, extent: vec2<u32>) -> vec2<i32> {
    return p - (vec2<i32>(extent) - vec2<i32>(i32(size.width), i32(size.height))) / 2;
}

// The straight-colour pixel of the layer at `p`, repeating its edges.
fn layer(p: vec2<i32>) -> vec4<f32> {
    let limit = vec2<i32>(i32(size.width), i32(size.height)) - 1;
    let bytes = floor(textureLoad(src_tex, clamp(p, vec2<i32>(0), limit), 0) * 255.0 + 0.5);
    var rgb = bytes.rgb;
    if bytes.a == 0.0 {
        rgb = vec3<f32>(0.0);
    } else if bytes.a < 255.0 {
        rgb = min(floor(bytes.rgb * (255.0 / bytes.a) + 0.5), vec3<f32>(255.0));
    }
    return vec4<f32>(rgb, bytes.a) / 255.0;
}

fn luma(c: vec3<f32>) -> f32 {
    return 0.299 * c.r + 0.587 * c.g + 0.114 * c.b;
}

// `(lightness, blue difference, red difference, alpha)`. Deblocking softens
// the lightness along the lines of the 8 × 8 grid.
@compute @workgroup_size(8, 8, 1)
fn cs_planes(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let at = canvas_at(vec2<i32>(gid.xy), textureDimensions(out_tex));
    let pixel = layer(at);
    var light = luma(pixel.rgb);
    let blue = pixel.b - light;
    let red = pixel.r - light;
    let inner = all(gid.xy > vec2<u32>(0u)) && all(gid.xy + 1u < textureDimensions(out_tex));
    // The position modulo 8. `at` is negative in the margin, where Vulkan
    // leaves `%` undefined.
    let grid = at & vec2<i32>(7);
    if values[8] > 0.5 && inner && (grid.x == 0 || grid.x == 7 || grid.y == 0 || grid.y == 7) {
        var sum = 0.0;
        for (var j = -1; j <= 1; j++) {
            for (var i = -1; i <= 1; i++) {
                sum += luma(layer(at + vec2<i32>(i, j)).rgb);
            }
        }
        light = 0.5 * light + 0.5 * sum / 9.0;
    }
    textureStore(out_tex, vec2<i32>(gid.xy), vec4<f32>(light, blue, red, pixel.a));
}

fn blurred(p: vec2<i32>, step: vec2<i32>) -> vec4<f32> {
    let reach = i32(values[0]);
    let last = vec2<i32>(textureDimensions(src_tex)) - 1;
    var sum = vec4<f32>(0.0);
    for (var i = -reach; i <= reach; i++) {
        let q = clamp(p + step * i, vec2<i32>(0), last);
        sum += textureLoad(src_tex, q, 0) * values[u32(1 + reach + i)];
    }
    return sum;
}

@compute @workgroup_size(8, 8, 1)
fn cs_blur_rows(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let p = vec2<i32>(gid.xy);
    textureStore(out_tex, p, blurred(p, vec2<i32>(1, 0)));
}

@compute @workgroup_size(8, 8, 1)
fn cs_blur_columns(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let p = vec2<i32>(gid.xy);
    textureStore(out_tex, p, blurred(p, vec2<i32>(0, 1)));
}

// The moments of the lightness guiding itself: `(g, p, g g, g p)`.
@compute @workgroup_size(8, 8, 1)
fn cs_light_moments(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let g = textureLoad(src_tex, p, 0).x;
    textureStore(out_tex, p, vec4<f32>(g, g, g * g, g * g));
}

// The linear model `p = a g + b` of each window: `(a, b)`.
@compute @workgroup_size(8, 8, 1)
fn cs_light_model(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let m = textureLoad(src_tex, p, 0);
    let variance = max(m.z - m.x * m.x, 0.0);
    let a = (m.w - m.x * m.y) / (variance + values[2]);
    textureStore(out_tex, p, vec4<f32>(a, m.y - a * m.x, 0.0, 0.0));
}

// Blends the smoothed lightness into the planes; `other_tex` holds the models.
@compute @workgroup_size(8, 8, 1)
fn cs_light_apply(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let p = vec2<i32>(gid.xy);
    var planes = textureLoad(src_tex, p, 0);
    let model = textureLoad(other_tex, p, 0);
    let smooth_light = model.x * planes.x + model.y;
    planes.x += (smooth_light - planes.x) * sqrt(values[1]);
    textureStore(out_tex, p, planes);
}

// The moments of the colour differences guided by the lightness:
// `(g, blue, red, g g)`.
@compute @workgroup_size(8, 8, 1)
fn cs_colour_moments(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let planes = textureLoad(src_tex, p, 0);
    textureStore(out_tex, p, vec4<f32>(planes.xyz, planes.x * planes.x));
}

// And `(g blue, g red)`.
@compute @workgroup_size(8, 8, 1)
fn cs_colour_products(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let planes = textureLoad(src_tex, p, 0);
    textureStore(out_tex, p, vec4<f32>(planes.x * planes.y, planes.x * planes.z, 0.0, 0.0));
}

// The models of both differences: `(a blue, b blue, a red, b red)`.
@compute @workgroup_size(8, 8, 1)
fn cs_colour_model(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let m = textureLoad(src_tex, p, 0);
    let n = textureLoad(other_tex, p, 0);
    let spread = max(m.w - m.x * m.x, 0.0) + values[5];
    let blue = (n.x - m.x * m.y) / spread;
    let red = (n.y - m.x * m.z) / spread;
    textureStore(out_tex, p, vec4<f32>(blue, m.y - blue * m.x, red, m.z - red * m.x));
}

@compute @workgroup_size(8, 8, 1)
fn cs_colour_apply(@builtin(global_invocation_id) gid: vec3<u32>) {
    if outside(gid) {
        return;
    }
    let p = vec2<i32>(gid.xy);
    var planes = textureLoad(src_tex, p, 0);
    let model = textureLoad(other_tex, p, 0);
    let blue = model.x * planes.x + model.y;
    let red = model.z * planes.x + model.w;
    planes.y += (blue - planes.y) * values[4];
    planes.z += (red - planes.z) * values[4];
    textureStore(out_tex, p, planes);
}

// Sharpens the lightness against its blur in `other_tex` and returns to RGB.
@compute @workgroup_size(8, 8, 1)
fn cs_finish(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let extent = textureDimensions(src_tex);
    let at = p + (vec2<i32>(extent) - vec2<i32>(i32(size.width), i32(size.height))) / 2;
    let planes = textureLoad(src_tex, at, 0);
    var light = planes.x;
    if values[7] > 0.0 {
        light += (light - textureLoad(other_tex, at, 0).x) * values[7] * 1.2;
    }
    let blue = planes.y + light;
    let red = planes.z + light;
    let green = (light - 0.299 * red - 0.114 * blue) / 0.587;
    let color = vec4<f32>(red, green, blue, planes.w);
    // Quantize the straight result like the CPU surface, then premultiply in
    // integers.
    let q = vec4<u32>(floor(clamp(color, vec4<f32>(0.0), vec4<f32>(1.0)) * 255.0 + 0.5));
    let rgb = (q.rgb * q.a + vec3<u32>(127u)) / 255u;
    textureStore(dst_tex, p, vec4<f32>(vec3<f32>(rgb), f32(q.a)) / 255.0);
}
