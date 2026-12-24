// Extrude (see `render_ir::photo_ops`), as `rust_motion_algo` computes it: the
// canvas is cut into square cells, which are pushed toward the viewer as blocks
// or raised as pyramids. The first pass takes the colour of every cell, the
// second draws them.
//
// `values` is `[kind, cell, reach, depth, flags, seed halves, half diagonal, 0,
// every byte / 255]`, with the flags of pyramids (1), heights from brightness
// (2), solid front faces (4) and masked incomplete blocks (8).
//
// Pixel centres and cell edges share a lattice, so blocks often start and stop
// covering a pixel at exactly the same point of their sweep. Which face shows
// then hangs on the last bit of the quotients: every operation on the way is
// rounded as the CPU rounds it.

struct Size {
    width: u32,
    height: u32,
    _pad0: u32,
    _pad1: u32,
};

// The layer.
@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var cells_out: texture_storage_2d<rgba32float, write>;
@group(0) @binding(1) var dst_tex: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var<uniform> size: Size;
@group(0) @binding(3) var<storage, read> values: array<f32>;
// For the second pass: the colour of every cell, and below them all the height,
// offset and offset per unit of distance of every cell.
@group(0) @binding(4) var cell_tex: texture_2d<f32>;

fn side() -> i32 {
    return i32(values[1]);
}

fn flag(bit: u32) -> bool {
    return (u32(values[4]) & bit) != 0u;
}

fn limit() -> vec2<i32> {
    return vec2<i32>(i32(size.width), i32(size.height));
}

// The number of cells that have pixels on the canvas.
fn grid() -> vec2<i32> {
    return (limit() + vec2<i32>(side() - 1)) / side();
}

// Returns `x` as a value the compiler cannot see through, so the operation
// that produced it stays one correctly rounded `f32` operation.
fn exact(x: f32) -> f32 {
    return bitcast<f32>(bitcast<u32>(x) ^ bitcast<u32>(values[8]));
}

// The halves of `x`, whose products are exact.
fn split(x: f32) -> vec2<f32> {
    let c = exact(4097.0 * x);
    let high = exact(c - exact(c - x));
    return vec2<f32>(high, exact(x - high));
}

// `a / b`, correctly rounded: the quotient of the hardware, which may be a few
// units off, plus what the exact remainder says it lacks.
fn divide(a: f32, b: f32) -> f32 {
    let q = exact(a / b);
    let p = exact(q * b);
    let x = split(q);
    let y = split(b);
    let high = exact(exact(x.x * y.x) - p);
    let middle = exact(exact(high + exact(x.x * y.y)) + exact(x.y * y.x));
    let error = exact(middle + exact(x.y * y.y));
    let remainder = exact(exact(a - p) - error);
    return exact(q + exact(remainder / b));
}

// The straight-colour pixel at `p`, as the CPU filter reads it.
fn straight(p: vec2<i32>) -> vec4<f32> {
    let bytes = floor(textureLoad(src_tex, p, 0) * 255.0 + 0.5);
    var rgb = bytes.rgb;
    if bytes.a == 0.0 {
        rgb = vec3<f32>(0.0);
    } else if bytes.a < 255.0 {
        rgb = min(floor(bytes.rgb * (255.0 / bytes.a) + 0.5), vec3<f32>(255.0));
    }
    return vec4<f32>(
        values[9u + u32(rgb.r)],
        values[9u + u32(rgb.g)],
        values[9u + u32(rgb.b)],
        values[9u + u32(bytes.a)],
    );
}

// The mean colour of each cell, from a sparse sample of its pixels.
@compute @workgroup_size(8, 8, 1)
fn cs_cells(@builtin(global_invocation_id) gid: vec3<u32>) {
    let cell = vec2<i32>(gid.xy);
    if any(cell >= grid()) {
        return;
    }
    let low = cell * side();
    let high = min(low + vec2<i32>(side()), limit());
    let step = max(side() / 8, 1);
    var sum = vec4<f32>(0.0);
    var count = 0.0;
    for (var y = low.y; y < high.y; y += step) {
        for (var x = low.x; x < high.x; x += step) {
            let pixel = straight(vec2<i32>(x, y));
            sum.r = exact(sum.r + exact(pixel.r * pixel.a));
            sum.g = exact(sum.g + exact(pixel.g * pixel.a));
            sum.b = exact(sum.b + exact(pixel.b * pixel.a));
            sum.a = exact(sum.a + pixel.a);
            count += 1.0;
        }
    }
    let alpha = divide(sum.a, count);
    var mean = vec4<f32>(0.0, 0.0, 0.0, alpha);
    if alpha > 1e-7 {
        mean.r = divide(divide(sum.r, count), alpha);
        mean.g = divide(divide(sum.g, count), alpha);
        mean.b = divide(divide(sum.b, count), alpha);
    }
    textureStore(cells_out, cell, mean);

    // How high the block of the cell stands, and how far its front face shifts.
    var height = 0.0;
    if flag(2u) {
        let red = exact(0.299 * mean.r);
        let green = exact(0.587 * mean.g);
        let blue = exact(0.114 * mean.b);
        height = clamp(exact(exact(red + green) + blue), 0.0, 1.0);
    } else {
        let seed = u32(values[5]) | (u32(values[6]) << 16u);
        height = hash01(cell.x, cell.y, 21u, seed);
    }
    let shift = divide(exact(values[2] * height), values[7]);
    let from_middle = centre_of(cell) - vec2<f32>(limit()) / 2.0;
    let offset = vec2<f32>(exact(from_middle.x * shift), exact(from_middle.y * shift));
    textureStore(cells_out, cell + vec2<i32>(0, grid().y), vec4<f32>(height, offset, shift));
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

// The height, offset and offset per unit of distance of a cell.
fn block_of(cell: vec2<i32>) -> vec4<f32> {
    return textureLoad(cell_tex, cell + vec2<i32>(0, grid().y), 0);
}

fn incomplete(cell: vec2<i32>) -> bool {
    return any((cell + vec2<i32>(1)) * side() > limit());
}

fn centre_of(cell: vec2<i32>) -> vec2<f32> {
    return vec2<f32>(cell * side()) + vec2<f32>(f32(side()) / 2.0);
}

// A face of the colour of its cell, darkened by `k`.
fn shade(colour: vec4<f32>, k: f32) -> vec4<f32> {
    return vec4<f32>(clamp(colour.rgb * k, vec3<f32>(0.0), vec3<f32>(1.0)), colour.a);
}

// Where along the sweep from the base of a block to its front face, `o` away,
// the square of half side `half` covers `p`; empty (low above high) if nowhere.
fn interval(p: f32, m: f32, o: f32, half: f32) -> vec2<f32> {
    if abs(o) < 1e-6 {
        if abs(p - m) <= half {
            return vec2<f32>(0.0, 1.0);
        }
        return vec2<f32>(1.0, 0.0);
    }
    let a = divide(p - m - half, o);
    let b = divide(p - m + half, o);
    return vec2<f32>(max(min(a, b), 0.0), min(max(a, b), 1.0));
}

// The first and last cells along one axis whose blocks can cover `p`: blocks
// lean away from the middle `bc` of the canvas, by at most `lean` of their
// distance from it.
fn candidates(p: f32, bc: f32, lean: f32, own: i32, around: i32, count: i32) -> vec2<i32> {
    let cell = f32(side());
    let half = cell / 2.0;
    let low = min(p - half, (p - half + lean * bc) / (1.0 + lean));
    let high = max(p + half, (p + half + lean * bc) / (1.0 + lean));
    let first = i32(floor((low - half) / cell));
    let last = i32(ceil((high - half) / cell));
    return vec2<i32>(max(max(first, own - around), 0), min(min(last, own + around), count - 1));
}

fn pyramid(p: vec2<i32>, centre: vec2<f32>) -> vec4<f32> {
    let own = p / side();
    let cell = f32(side());
    let colour = textureLoad(cell_tex, own, 0);
    let offset = centre - centre_of(own);
    let height = block_of(own).x * values[3] / 255.0 * cell;
    let s = cell / 2.0;
    var normal = vec2<f32>(0.0);
    if abs(offset.x) >= abs(offset.y) {
        normal.x = select(-height, height, offset.x >= 0.0);
    } else {
        normal.y = select(-height, height, offset.y >= 0.0);
    }
    let norm = sqrt(normal.x * normal.x + normal.y * normal.y + s * s);
    // Light from the top left.
    let lambert = max((normal.x * -0.5 + normal.y * -0.5 + s * 0.70710677) / norm, 0.0);
    return shade(colour, 0.35 + 0.9 * lambert);
}

// The highest block that covers the pixel wins; `kept` if none does.
fn blocks(p: vec2<i32>, centre: vec2<f32>, kept: vec4<f32>) -> vec4<f32> {
    let cell = f32(side());
    let half = cell / 2.0;
    let reach = values[2];
    let middle = vec2<f32>(limit()) / 2.0;
    let lean = reach / values[7];
    let around = i32(ceil(reach / cell)) + 1;
    let own = p / side();
    let count = grid();
    let across = candidates(centre.x, middle.x, lean, own.x, around, count.x);
    let down = candidates(centre.y, middle.y, lean, own.y, around, count.y);

    var best = -1.0;
    var best_cell = vec2<i32>(0);
    var best_face = 0u;
    for (var cy = down.x; cy <= down.y; cy++) {
        for (var cx = across.x; cx <= across.y; cx++) {
            let at = vec2<i32>(cx, cy);
            if flag(8u) && incomplete(at) {
                continue;
            }
            let block = block_of(at);
            let height = block.x;
            if best >= height {
                continue;
            }
            let m = centre_of(at);
            let o = block.yz;
            let ix = interval(centre.x, m.x, o.x, half);
            if ix.x > ix.y {
                continue;
            }
            let iy = interval(centre.y, m.y, o.y, half);
            if iy.x > iy.y {
                continue;
            }
            let enter = max(ix.x, iy.x);
            let leave = min(ix.y, iy.y);
            if enter > leave {
                continue;
            }
            var face = 0u;
            if leave < 1.0 {
                if ix.y < iy.y {
                    face = select(2u, 1u, o.x > 0.0);
                } else {
                    face = select(4u, 3u, o.y > 0.0);
                }
            }
            best = height;
            best_cell = at;
            best_face = face;
        }
    }
    if best < 0.0 {
        return kept;
    }
    let colour = textureLoad(cell_tex, best_cell, 0);
    if best_face == 0u {
        if flag(4u) {
            return shade(colour, 1.0);
        }
        // The layer, shifted with the face.
        let off = block_of(best_cell).yz;
        let moved = vec2<f32>(exact(centre.x - off.x), exact(centre.y - off.y));
        let low = best_cell * side();
        let at = clamp(vec2<i32>(floor(moved)), low, low + vec2<i32>(side() - 1));
        return straight(clamp(at, vec2<i32>(0), limit() - vec2<i32>(1)));
    }
    // Light from the top left: the left and top sides are lit.
    var k = 0.45;
    if best_face == 1u {
        k = 0.85;
    } else if best_face == 2u {
        k = 0.55;
    } else if best_face == 3u {
        k = 0.95;
    }
    return shade(colour, k);
}

@compute @workgroup_size(8, 8, 1)
fn cs_draw(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.width || gid.y >= size.height {
        return;
    }
    let p = vec2<i32>(gid.xy);
    let centre = vec2<f32>(p) + vec2<f32>(0.5);
    let kept = straight(p);
    var colour = kept;
    if flag(1u) {
        if !(flag(8u) && incomplete(p / side())) {
            colour = pyramid(p, centre);
        }
    } else {
        colour = blocks(p, centre, kept);
    }
    let q = vec4<u32>(floor(colour * 255.0 + 0.5));
    let rgb = (q.rgb * q.a + vec3<u32>(127u)) / 255u;
    textureStore(dst_tex, p, vec4<f32>(vec3<f32>(rgb), f32(q.a)) / 255.0);
}
