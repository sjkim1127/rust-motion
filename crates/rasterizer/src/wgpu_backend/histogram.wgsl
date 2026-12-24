// Median, Dust & Scratches and Surface Blur: each invocation walks one row and
// keeps a histogram of the straight-colour levels in its window, which slides
// one column at a time, so a pixel costs one column out and one in per row of
// the window at any radius. Samples beyond the canvas repeat its edge.
//
// `values` is `[kind, mode, reach, tolerance, half_width[0 ..= reach], ...]`,
// the half widths being those of the rows `reach` above to `reach` below. Dust
// & Scratches adds, for every level, the lowest and highest median that leaves
// it unchanged.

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

const SURFACE: u32 = 0u;
const DUST: u32 = 2u;

// Counts per level and per block of 16 levels, for each channel.
var<private> levels: array<array<u32, 256>, 4>;
var<private> blocks: array<array<u32, 16>, 4>;

// The straight-colour bytes of the texel nearest to `p`.
fn straight(p: vec2<i32>) -> vec4<u32> {
    let inside = clamp(p, vec2<i32>(0), vec2<i32>(i32(size.width), i32(size.height)) - 1);
    let bytes = floor(textureLoad(src_tex, inside, 0) * 255.0 + 0.5);
    var rgb = bytes.rgb;
    if bytes.a == 0.0 {
        rgb = vec3<f32>(0.0);
    } else if bytes.a < 255.0 {
        rgb = min(floor(bytes.rgb * (255.0 / bytes.a) + 0.5), vec3<f32>(255.0));
    }
    return vec4<u32>(vec4<f32>(rgb, bytes.a));
}

// Adds `delta` to the counts of a sample; `0xffffffffu` takes it out again.
fn count(p: vec2<i32>, delta: u32) {
    let sample = straight(p);
    // Surface Blur leaves transparent pixels out.
    if u32(values[1]) == SURFACE && sample.a == 0u {
        return;
    }
    for (var c = 0u; c < 4u; c++) {
        levels[c][sample[c]] += delta;
        blocks[c][sample[c] >> 4u] += delta;
    }
}

// The level of rank `rank`, counting from zero.
fn level_of_rank(c: u32, rank: u32) -> u32 {
    var below = 0u;
    var block = 0u;
    while block < 15u && below + blocks[c][block] <= rank {
        below += blocks[c][block];
        block++;
    }
    var level = block * 16u;
    while level < block * 16u + 15u && below + levels[c][level] <= rank {
        below += levels[c][level];
        level++;
    }
    return level;
}

// The mean of the levels near `centre`, weighted by how near they are.
fn surface(c: u32, centre: u32) -> f32 {
    let tolerance = values[3];
    let reach = u32(min(ceil(tolerance * 255.0), 255.0));
    let low = centre - min(centre, reach);
    let high = min(centre + reach, 255u);
    let own = f32(centre) / 255.0;
    var sum = 0.0;
    var total = 0.0;
    for (var block = low >> 4u; block <= high >> 4u; block++) {
        if blocks[c][block] == 0u {
            continue;
        }
        for (var level = max(block * 16u, low); level <= min(block * 16u + 15u, high); level++) {
            let n = levels[c][level];
            if n == 0u {
                continue;
            }
            let v = f32(level) / 255.0;
            let weight = max(1.0 - abs(v - own) / tolerance, 0.0);
            sum += v * weight * f32(n);
            total += weight * f32(n);
        }
    }
    if total > 0.0 {
        return sum / total;
    }
    return own;
}

fn surface_byte(c: u32, own: u32) -> u32 {
    return u32(floor(clamp(surface(c, own), 0.0, 1.0) * 255.0 + 0.5));
}

// The median of the window, or for Dust & Scratches `own` where the table
// says that the median leaves it unchanged.
fn median_byte(c: u32, own: u32, rank: u32, mode: u32, table: u32) -> u32 {
    let median = level_of_rank(c, rank);
    if mode == DUST {
        let at = table + own * 2u;
        if f32(median) >= values[at] && f32(median) <= values[at + 1u] {
            return own;
        }
    }
    return median;
}

@compute @workgroup_size(16, 1, 1)
fn cs_histogram(@builtin(global_invocation_id) gid: vec3<u32>) {
    if gid.x >= size.height {
        return;
    }
    let y = i32(gid.x);
    let mode = u32(values[1]);
    let reach = i32(values[2]);
    let width = i32(size.width);
    var samples = 0u;
    for (var dy = -reach; dy <= reach; dy++) {
        let half_width = i32(values[4u + u32(abs(dy))]);
        for (var x = -half_width; x <= half_width; x++) {
            count(vec2<i32>(x, y + dy), 1u);
        }
        samples += u32(2 * half_width + 1);
    }
    // Where the table of Dust & Scratches starts.
    let table = 5u + u32(reach);
    for (var x = 0; x < width; x++) {
        let own = straight(vec2<i32>(x, y));
        // Built whole: FXC cannot compile a write to a vector component picked
        // by a loop variable inside this loop.
        var out: vec4<u32>;
        if mode == SURFACE {
            out = vec4<u32>(
                surface_byte(0u, own.r),
                surface_byte(1u, own.g),
                surface_byte(2u, own.b),
                own.a,
            );
        } else {
            let rank = samples / 2u;
            out = vec4<u32>(
                median_byte(0u, own.r, rank, mode, table),
                median_byte(1u, own.g, rank, mode, table),
                median_byte(2u, own.b, rank, mode, table),
                median_byte(3u, own.a, rank, mode, table),
            );
        }
        let rgb = (out.rgb * out.a + vec3<u32>(127u)) / 255u;
        textureStore(dst_tex, vec2<i32>(x, y), vec4<f32>(vec3<f32>(rgb), f32(out.a)) / 255.0);
        if x + 1 < width {
            for (var dy = -reach; dy <= reach; dy++) {
                let half_width = i32(values[4u + u32(abs(dy))]);
                count(vec2<i32>(x - half_width, y + dy), 0xffffffffu);
                count(vec2<i32>(x + 1 + half_width, y + dy), 1u);
            }
        }
    }
}
