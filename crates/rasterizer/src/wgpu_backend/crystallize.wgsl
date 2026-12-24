// Crystallize (see `render_ir::photo_ops`), as `rust_motion_algo` computes it:
// every pixel joins the nearest of the jittered points around it and takes the
// colour under that point. A point outside the canvas gives its cell the mean
// of the cell's premultiplied pixels instead, which the first pass sums.
//
// `values` is `[0, cell, seed halves, columns, rows, cell of every column of
// pixels, cell of every row]`.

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
// For each cell at the edges: the sums of colour × alpha and of alpha as pairs
// of low and high words, then the pixel count.
@group(0) @binding(4) var<storage, read_write> sums: array<atomic<u32>>;

const WORDS: u32 = 9u;

// Returns `x` as a value the compiler cannot see through, so the operation
// that produced it stays one correctly rounded `f32` operation.
fn exact(x: f32) -> f32 {
    return bitcast<f32>(bitcast<u32>(x) ^ bitcast<u32>(values[0]));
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

// The jittered point of a cell, rounded as the CPU rounds it.
fn point_of(cell: vec2<i32>) -> vec2<f32> {
    let side = values[1];
    let seed = u32(values[2]) | (u32(values[3]) << 16u);
    let jitter_x = exact(0.8 * hash01(cell.x, cell.y, 11u, seed));
    let jitter_y = exact(0.8 * hash01(cell.x, cell.y, 12u, seed));
    let x = exact(exact(exact(f32(cell.x) + 0.1) + jitter_x) * side);
    let y = exact(exact(exact(f32(cell.y) + 0.1) + jitter_y) * side);
    return vec2<f32>(x, y);
}

// The cell whose point is nearest to the centre of pixel `p`.
fn owner(p: vec2<i32>) -> vec2<i32> {
    let centre = vec2<f32>(p) + vec2<f32>(0.5);
    let home = vec2<i32>(i32(values[6u + u32(p.x)]), i32(values[6u + size.width + u32(p.y)]));
    var best = home;
    var nearest = 3.4e38;
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let cell = home + vec2<i32>(dx, dy);
            let q = point_of(cell);
            let ax = exact(q.x - centre.x);
            let ay = exact(q.y - centre.y);
            let distance_squared = exact(exact(ax * ax) + exact(ay * ay));
            if distance_squared < nearest {
                nearest = distance_squared;
                best = cell;
            }
        }
    }
    return best;
}

// Where the sums of a cell at the edges are: four columns of cells, then four
// rows. Cells elsewhere keep their points inside the canvas.
fn slot(cell: vec2<i32>) -> i32 {
    let columns = i32(values[4]);
    let rows = i32(values[5]);
    let tall = rows + 3;
    let wide = columns + 3;
    var column = -1;
    if cell.x == -1 {
        column = 0;
    } else if cell.x >= columns - 1 {
        column = cell.x - columns + 2;
    }
    if column >= 0 {
        return column * tall + cell.y + 1;
    }
    var row = -1;
    if cell.y == -1 {
        row = 0;
    } else if cell.y >= rows - 1 {
        row = cell.y - rows + 2;
    }
    if row >= 0 {
        return 4 * tall + row * wide + cell.x + 1;
    }
    return -1;
}

// The pixel under a cell's point, if the point is on the canvas.
fn point_pixel(cell: vec2<i32>) -> vec3<i32> {
    let q = vec2<i32>(floor(point_of(cell)));
    let limit = vec2<i32>(i32(size.width), i32(size.height));
    let on = all(q >= vec2<i32>(0)) && all(q < limit);
    return vec3<i32>(q, select(0, 1, on));
}

// The straight-colour bytes of the pixel at `p`.
fn straight_bytes(p: vec2<i32>) -> vec4<u32> {
    let bytes = floor(textureLoad(src_tex, p, 0) * 255.0 + 0.5);
    let a = u32(bytes.a);
    if a == 0u {
        return vec4<u32>(0u);
    }
    var straight = bytes.rgb;
    if a != 255u {
        straight = min(floor(bytes.rgb * (255.0 / bytes.a) + 0.5), vec3<f32>(255.0));
    }
    return vec4<u32>(vec3<u32>(straight), a);
}

fn accumulate(at: u32, value: u32) {
    let before = atomicAdd(&sums[at], value);
    if before + value < before {
        atomicAdd(&sums[at + 1u], 1u);
    }
}

fn total(at: u32) -> f32 {
    return f32(atomicLoad(&sums[at + 1u])) * 4294967296.0 + f32(atomicLoad(&sums[at]));
}

@compute @workgroup_size(8, 8, 1)
fn cs_sum(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let cell = owner(p);
    let at = slot(cell);
    if at < 0 || point_pixel(cell).z == 1 {
        return;
    }
    let pixel = straight_bytes(p);
    let base = u32(at) * WORDS;
    accumulate(base, pixel.r * pixel.a);
    accumulate(base + 2u, pixel.g * pixel.a);
    accumulate(base + 4u, pixel.b * pixel.a);
    accumulate(base + 6u, pixel.a);
    atomicAdd(&sums[base + 8u], 1u);
}

@compute @workgroup_size(8, 8, 1)
fn cs_fill(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let cell = owner(p);
    let under = point_pixel(cell);
    var q = vec4<u32>(0u);
    if under.z == 1 {
        q = straight_bytes(under.xy);
    } else {
        let at = slot(cell);
        if at >= 0 {
            let base = u32(at) * WORDS;
            let alpha = total(base + 6u);
            if alpha > 0.0 {
                let count = f32(atomicLoad(&sums[base + 8u]));
                let colour = vec3<f32>(total(base), total(base + 2u), total(base + 4u));
                let rgb = min(floor(colour / alpha + vec3<f32>(0.5)), vec3<f32>(255.0));
                let a = min(floor(alpha / count + 0.5), 255.0);
                q = vec4<u32>(vec3<u32>(rgb), u32(a));
            }
        }
    }
    let rgb = (q.rgb * q.a + vec3<u32>(127u)) / 255u;
    textureStore(dst_tex, p, vec4<f32>(vec3<f32>(rgb), f32(q.a)) / 255.0);
}
