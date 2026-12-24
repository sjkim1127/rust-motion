// Minimum and Maximum: the extreme of every channel over a square or a disc,
// with samples beyond the canvas repeating its edge.
//
// Level `k` of a texture array holds the extreme of the `2^k` straight-colour
// texels starting at each texel of a row, so any horizontal window is the
// extreme of two entries and each pixel costs one window per row of the shape.
//
// `values` is `[kind, is_maximum, reach, half_width[0 ..= reach]]`, the half
// widths being those of the rows `reach` above to `reach` below.

struct Size {
    width: u32,
    height: u32,
    // How far apart the two entries of the previous level are.
    step: u32,
    _pad: u32,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(0) var levels_tex: texture_2d_array<f32>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> size: Size;
@group(0) @binding(3) var<storage, read> values: array<f32>;

fn extreme(a: vec4<f32>, b: vec4<f32>) -> vec4<f32> {
    if values[1] > 0.5 {
        return max(a, b);
    }
    return min(a, b);
}

// Level 0: the straight colours, stored without premultiplying.
@compute @workgroup_size(8, 8, 1)
fn cs_straight(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let bytes = floor(textureLoad(src_tex, p, 0) * 255.0 + 0.5);
    var straight = bytes.rgb;
    if bytes.a == 0.0 {
        straight = vec3<f32>(0.0);
    } else if bytes.a < 255.0 {
        straight = min(floor(bytes.rgb * (255.0 / bytes.a) + 0.5), vec3<f32>(255.0));
    }
    textureStore(dst_tex, p, vec4<f32>(straight, bytes.a) / 255.0);
}

@compute @workgroup_size(8, 8, 1)
fn cs_widen(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let next = vec2<i32>(i32(min(gid.x + size.step, size.width - 1u)), p.y);
    textureStore(dst_tex, p, extreme(textureLoad(src_tex, p, 0), textureLoad(src_tex, next, 0)));
}

@compute @workgroup_size(8, 8, 1)
fn cs_extreme(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let reach = i32(values[2]);
    let last = vec2<i32>(i32(size.width), i32(size.height)) - 1;
    var result = textureLoad(levels_tex, p, 0, 0);
    // Rows beyond the canvas repeat its edge row, whose widest window, the one
    // nearest the centre, already covers theirs.
    for (var dy = -min(reach, p.y); dy <= min(reach, last.y - p.y); dy++) {
        let half_width = i32(values[3u + u32(abs(dy))]);
        let low = max(p.x - half_width, 0);
        let high = min(p.x + half_width, last.x);
        let level = firstLeadingBit(u32(high - low + 1));
        let y = p.y + dy;
        let left = textureLoad(levels_tex, vec2<i32>(low, y), i32(level), 0);
        let right = textureLoad(levels_tex, vec2<i32>(high - i32(1u << level) + 1, y), i32(level), 0);
        result = extreme(result, extreme(left, right));
    }
    let q = vec4<u32>(floor(result * 255.0 + 0.5));
    let rgb = (q.rgb * q.a + vec3<u32>(127u)) / 255u;
    textureStore(dst_tex, p, vec4<f32>(vec3<f32>(rgb), f32(q.a)) / 255.0);
}
