// "Moth Above the Stone Gate": an original surreal layered collage.
//
// Layers, back to front: scalloped spiral-ray op-art sky (WGSL), a distant ridge and a
// faceted sandstone arch that frames a second sky (WGSL), a luna moth with blinking
// eyespots (WGSL, outlines flattened from Bezier curves in Rhai) with feathery antennae
// (Rhai paths), a flower meadow (WGSL), drifting seeds (Rhai circles), print overlay (WGSL).
//
// Designed at 1080x1350. The loop is one pass of `duration` frames (4 s).
// The shaders need `--backend gpu`: the CPU backend does not run WGSL.
//
// Everything is drawn by code: no image, texture or font files.
//
//   cargo run --release -p rust-motion-cli --features gpu -- render \
//     --script examples/luna-moth-collage.rhai --backend gpu \
//     --width 1080 --height 1350 --fps 30 --duration 120 -o luna-moth.mp4
//
// For one still, replace `-o luna-moth.mp4` with:
//   --codec png --frame-start 0 --frame-end 0 -o luna-moth.png
//
// Third-party code, used under the MIT License below:
//
//   sd_outline, sd_opening, sd_fore, sd_hind and seg_d: the polygon and segment distance
//   functions sdPolygon and sdSegment by Inigo Quilez, ported to WGSL.
//   https://iquilezles.org/articles/distfunctions2d/
//   Copyright (c) Inigo Quilez
//
//   hu: one step of the 32-bit LCG of the PCG library followed by its RXS-M-XS output
//   permutation, used as a hash. https://github.com/imneme/pcg-c
//   Copyright (c) 2014-2017 Melissa O'Neill and PCG Project contributors
//
// MIT License
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

// ------------------------------------------------------------------ WGSL: shared
fn wgsl_common() {
    `
const PI: f32 = 3.14159265;
const TAU: f32 = 6.2831853;
const DESIGN: vec2<f32> = vec2<f32>(1080.0, 1350.0);

// PCG hash from pcg-c (MIT); see the header of this script.
fn hu(x: u32) -> u32 {
    let v = x * 747796405u + 2891336453u;
    let w = ((v >> ((v >> 28u) + 4u)) ^ v) * 277803737u;
    return (w >> 22u) ^ w;
}
fn h2(p: vec2<f32>) -> f32 {
    let i = vec2<i32>(floor(p));
    return f32(hu(bitcast<u32>(i.x) + hu(bitcast<u32>(i.y))) >> 8u) / 16777216.0;
}
fn vn(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let w = f * f * (3.0 - 2.0 * f);
    return mix(mix(h2(i), h2(i + vec2<f32>(1.0, 0.0)), w.x),
               mix(h2(i + vec2<f32>(0.0, 1.0)), h2(i + vec2<f32>(1.0, 1.0)), w.x), w.y);
}
fn fbm(p: vec2<f32>) -> f32 {
    var q = p;
    var a = 0.5;
    var s = 0.0;
    for (var i = 0; i < 4; i = i + 1) {
        s = s + a * vn(q);
        q = q * 2.03 + vec2<f32>(11.3, 7.7);
        a = a * 0.5;
    }
    return s / 0.9375;
}
fn rgb(r: f32, g: f32, b: f32) -> vec3<f32> { return vec3<f32>(r, g, b) / 255.0; }

// Faded vintage print grade: lifted blue-violet blacks, warm paper highlights.
fn grade(c: vec3<f32>) -> vec3<f32> {
    let l = dot(c, vec3<f32>(0.299, 0.587, 0.114));
    var s = mix(vec3<f32>(l), c, 1.10);
    s = clamp(s, vec3<f32>(0.0), vec3<f32>(1.0));
    s = mix(s, s * s * (3.0 - 2.0 * s), 0.28);
    let lift = rgb(28.0, 18.0, 46.0);
    let paper = rgb(255.0, 245.0, 219.0);
    return lift + s * (paper - lift);
}
`
}

// ------------------------------------------------------------------ WGSL: sky
fn wgsl_sky() {
    `
// Cross-section of one ridge: dark groove, body colour, bright crest, groove.
fn ridge(t: f32, dark: vec3<f32>, body: vec3<f32>, crest: vec3<f32>) -> vec3<f32> {
    var c = mix(dark, body, smoothstep(0.06, 0.48, t));
    c = mix(c, crest, smoothstep(0.50, 0.76, t));
    c = mix(c, body * 0.8, smoothstep(0.79, 0.87, t));
    c = mix(c, dark, smoothstep(0.88, 1.0, t));
    return c;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let p = in.uv * DESIGN;
    let loop_t = u.params.z;
    let cam = u.params.xy;
    let center = vec2<f32>(540.0, 455.0) + cam * vec2<f32>(5.0, 3.0);
    let q = p - center;
    let r = max(length(q), 6.0);
    let ang = atan2(q.x, -q.y);
    let px = DESIGN.x / u.resolution.x;

    let petals = 24.0;
    let rings = 6.4;
    let lr = log(r);
    // All rings share one phase, so the cusps line up into spiral rays.
    let a = ang + 0.30 * lr - loop_t * TAU / petals;
    let ph = a * petals * 0.5;
    let s = pow(abs(cos(ph)), 0.55);
    // Rings flow outward by two bands and turn by one petal in each loop.
    let v = lr * rings - loop_t * 2.0 - 0.92 * s + 0.10 * sin(2.0 * ph) * sin(lr * 3.0);
    let k = floor(v);
    let t = fract(v);
    let odd = abs(k - 2.0 * floor(k * 0.5));

    let cool = ridge(t, rgb(12.0, 8.0, 40.0), rgb(30.0, 98.0, 122.0), rgb(208.0, 238.0, 204.0));
    let warm = ridge(t, rgb(38.0, 6.0, 46.0), rgb(186.0, 44.0, 82.0), rgb(255.0, 212.0, 136.0));
    var col = select(cool, warm, odd > 0.5);
    // Round each petal across its width.
    col = col * (0.56 + 0.52 * s);
    col = col + vec3<f32>(0.16, 0.15, 0.12) * pow(s, 6.0) * smoothstep(0.45, 0.72, t) * (1.0 - smoothstep(0.76, 0.86, t));

    // Crisp rays through the cusps, each with a thin lit flank.
    let dph = abs(fract(ph / PI) - 0.5) * PI;
    let dpx = dph / (petals * 0.5) * r * 0.958;
    let wline = 0.7 + r * 0.0042;
    let line = 1.0 - smoothstep(wline - px, wline + px, dpx);
    let flank = smoothstep(wline, wline + px * 1.5, dpx) * (1.0 - smoothstep(wline + 1.5 + r * 0.004, wline + 3.5 + r * 0.006, dpx));
    col = mix(col, rgb(255.0, 224.0, 176.0), flank * 0.34 * smoothstep(90.0, 260.0, r));
    col = mix(col, rgb(16.0, 6.0, 36.0), line * 0.92);

    // Fade the finest rings into a solid tone so that they do not alias.
    col = mix(rgb(58.0, 20.0, 76.0), col, smoothstep(24.0, 96.0, r));
    // Night well behind the focal symbol and a warm halo around it.
    col = mix(col, col * rgb(148.0, 122.0, 172.0), 1.0 - smoothstep(130.0, 440.0, r));
    let halo = exp(-pow(r / 175.0, 2.0));
    col = col + rgb(255.0, 184.0, 96.0) * halo * 0.62;
    // Deeper towards the top corners.
    col = col * (1.0 - 0.26 * smoothstep(480.0, 900.0, r));

    var out = grade(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)));
    out = out + (h2(p * 0.9) - 0.5) * 0.05;
    return vec4<f32>(out, 1.0);
}
`
}

// ------------------------------------------------------------------ WGSL: stone arch
fn wgsl_arch() {
    `
const N_OUT: i32 = 41;
const N_IN: i32 = 13;

var<private> OUTLINE: array<vec2<f32>, 41> = array<vec2<f32>, 41>(
    vec2<f32>(-60.0, 1080.0), vec2<f32>(-60.0, 850.0), vec2<f32>(24.0, 826.0), vec2<f32>(58.0, 790.0),
    vec2<f32>(78.0, 716.0), vec2<f32>(96.0, 668.0), vec2<f32>(146.0, 658.0), vec2<f32>(160.0, 686.0),
    vec2<f32>(196.0, 678.0), vec2<f32>(214.0, 722.0), vec2<f32>(232.0, 806.0), vec2<f32>(270.0, 824.0),
    vec2<f32>(300.0, 796.0), vec2<f32>(316.0, 726.0), vec2<f32>(350.0, 684.0), vec2<f32>(398.0, 668.0),
    vec2<f32>(470.0, 650.0), vec2<f32>(545.0, 660.0), vec2<f32>(612.0, 646.0), vec2<f32>(682.0, 658.0),
    vec2<f32>(736.0, 682.0), vec2<f32>(762.0, 724.0), vec2<f32>(786.0, 696.0), vec2<f32>(800.0, 600.0),
    vec2<f32>(816.0, 536.0), vec2<f32>(842.0, 524.0), vec2<f32>(866.0, 552.0), vec2<f32>(874.0, 618.0),
    vec2<f32>(902.0, 624.0), vec2<f32>(918.0, 664.0), vec2<f32>(924.0, 752.0), vec2<f32>(956.0, 766.0),
    vec2<f32>(974.0, 724.0), vec2<f32>(1014.0, 716.0), vec2<f32>(1040.0, 742.0), vec2<f32>(1052.0, 816.0),
    vec2<f32>(1140.0, 838.0), vec2<f32>(1140.0, 1080.0), vec2<f32>(900.0, 1100.0), vec2<f32>(500.0, 1100.0),
    vec2<f32>(100.0, 1100.0));

var<private> OPENING: array<vec2<f32>, 13> = array<vec2<f32>, 13>(
    vec2<f32>(364.0, 1040.0), vec2<f32>(378.0, 920.0), vec2<f32>(388.0, 840.0), vec2<f32>(414.0, 778.0),
    vec2<f32>(458.0, 736.0), vec2<f32>(520.0, 716.0), vec2<f32>(582.0, 720.0), vec2<f32>(640.0, 748.0),
    vec2<f32>(676.0, 794.0), vec2<f32>(692.0, 856.0), vec2<f32>(700.0, 934.0), vec2<f32>(720.0, 1040.0),
    vec2<f32>(540.0, 1060.0));

// Signed distance to a polygon, negative inside. sd_outline and sd_opening are
// Inigo Quilez's sdPolygon (MIT); see the header of this script.
fn sd_outline(p: vec2<f32>) -> f32 {
    var d = 1e12;
    var s = 1.0;
    var j = N_OUT - 1;
    for (var i = 0; i < N_OUT; i = i + 1) {
        let vi = OUTLINE[i];
        let e = OUTLINE[j] - vi;
        let w = p - vi;
        let b = w - e * clamp(dot(w, e) / dot(e, e), 0.0, 1.0);
        d = min(d, dot(b, b));
        let c1 = p.y >= vi.y;
        let c2 = p.y < OUTLINE[j].y;
        let c3 = e.x * w.y > e.y * w.x;
        if ((c1 && c2 && c3) || (!c1 && !c2 && !c3)) { s = -s; }
        j = i;
    }
    return s * sqrt(d);
}
fn sd_opening(p: vec2<f32>) -> f32 {
    var d = 1e12;
    var s = 1.0;
    var j = N_IN - 1;
    for (var i = 0; i < N_IN; i = i + 1) {
        let vi = OPENING[i];
        let e = OPENING[j] - vi;
        let w = p - vi;
        let b = w - e * clamp(dot(w, e) / dot(e, e), 0.0, 1.0);
        d = min(d, dot(b, b));
        let c1 = p.y >= vi.y;
        let c2 = p.y < OPENING[j].y;
        let c3 = e.x * w.y > e.y * w.x;
        if ((c1 && c2 && c3) || (!c1 && !c2 && !c3)) { s = -s; }
        j = i;
    }
    return s * sqrt(d);
}
fn rough(p: vec2<f32>) -> vec2<f32> {
    let a = vec2<f32>(fbm(p * 0.028), fbm(p * 0.028 + vec2<f32>(31.0, 17.0))) - 0.5;
    let b = vec2<f32>(vn(p * 0.11), vn(p * 0.11 + vec2<f32>(5.0, 41.0))) - 0.5;
    return p + a * 30.0 + b * 8.0;
}
fn rock_sd(p: vec2<f32>) -> f32 {
    let w = rough(p);
    return max(sd_outline(w), -sd_opening(w));
}

// Cellular facets: offset from the cell point, edge distance and a cell random.
fn facet(p: vec2<f32>) -> vec4<f32> {
    let i = floor(p);
    let f = fract(p);
    var f1 = 9.0;
    var f2 = 9.0;
    var off = vec2<f32>(0.0);
    var id = vec2<f32>(0.0);
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let g = vec2<f32>(f32(x), f32(y));
            let o = vec2<f32>(h2(i + g), h2(i + g + vec2<f32>(37.0, 91.0)));
            let rv = g + 0.15 + 0.7 * o - f;
            let d = 0.45 * length(rv) + 0.55 * max(abs(rv.x), abs(rv.y));
            if (d < f1) { f2 = f1; f1 = d; off = -rv; id = i + g; }
            else if (d < f2) { f2 = d; }
        }
    }
    return vec4<f32>(off, f2 - f1, h2(id + vec2<f32>(5.0, 13.0)));
}

// The second sky seen through the gate: dusk, a crescent and two far ridges.
fn portal(p: vec2<f32>) -> vec3<f32> {
    let y = p.y + 6.0 * sin(p.x * 0.02);
    var c = mix(rgb(16.0, 14.0, 62.0), rgb(104.0, 36.0, 112.0), smoothstep(736.0, 820.0, y));
    c = mix(c, rgb(240.0, 104.0, 92.0), smoothstep(808.0, 872.0, y));
    c = mix(c, rgb(255.0, 220.0, 142.0), smoothstep(862.0, 912.0, y));
    let cp = p / 12.0;
    let cell = floor(cp);
    if (h2(cell) > 0.86 && p.y < 830.0) {
        let o = vec2<f32>(h2(cell + 7.0), h2(cell + 3.0)) * 0.6 + 0.2;
        let d = length(fract(cp) - o);
        c = mix(c, rgb(255.0, 248.0, 222.0), (1.0 - smoothstep(0.07, 0.20, d)) * (1.0 - smoothstep(790.0, 832.0, p.y)));
    }
    let m = vec2<f32>(548.0, 792.0);
    let dm = length(p - m);
    c = c + rgb(255.0, 196.0, 150.0) * exp(-dm * dm / 2600.0) * 0.42;
    let disc = 1.0 - smoothstep(32.0, 34.0, dm);
    let bite = 1.0 - smoothstep(29.0, 31.0, length(p - m - vec2<f32>(14.0, -9.0)));
    let moon = rgb(255.0, 240.0, 208.0) * (0.9 + 0.2 * vn(p * 0.14));
    c = mix(c, moon, disc * (1.0 - bite));
    let r1 = 872.0 + (fbm(vec2<f32>(p.x * 0.022, 4.0)) - 0.5) * 84.0;
    c = mix(c, rgb(128.0, 56.0, 126.0), smoothstep(-1.5, 1.5, p.y - r1));
    let r2 = 900.0 + (fbm(vec2<f32>(p.x * 0.031, 9.0)) - 0.5) * 70.0;
    c = mix(c, rgb(52.0, 24.0, 84.0), smoothstep(-1.5, 1.5, p.y - r2));
    return c;
}

fn over(dst: vec4<f32>, c: vec3<f32>, a: f32) -> vec4<f32> {
    let oa = a + dst.a * (1.0 - a);
    let oc = (c * a + dst.rgb * dst.a * (1.0 - a)) / max(oa, 0.0001);
    return vec4<f32>(oc, oa);
}

fn rock_color(p: vec2<f32>) -> vec3<f32> {
    // Sandstone beds, gently folded.
    let fold = (fbm(p * vec2<f32>(0.006, 0.004)) - 0.5) * 66.0 + p.x * 0.035;
    let band = (p.y + fold) / 27.0;
    let bi = floor(band);
    let bf = fract(band);
    var cols = array<vec3<f32>, 6>(
        rgb(232.0, 132.0, 100.0), rgb(246.0, 172.0, 128.0), rgb(252.0, 216.0, 172.0),
        rgb(204.0, 94.0, 102.0), rgb(238.0, 152.0, 92.0), rgb(218.0, 132.0, 146.0));
    let c0 = cols[i32(h2(vec2<f32>(bi, 3.0)) * 5.999)];
    let c1 = cols[i32(h2(vec2<f32>(bi + 1.0, 3.0)) * 5.999)];
    var base = mix(c0, c1, smoothstep(0.86, 1.0, bf));
    base = mix(base, rgb(252.0, 228.0, 198.0), smoothstep(0.60, 0.80, fbm(p * 0.016 + vec2<f32>(9.0, 2.0))) * 0.55);

    // Buttresses (large facets) broken into blocks (small facets).
    let wp = p + vec2<f32>((fbm(p * 0.02) - 0.5) * 34.0, (fbm(p * 0.013 + vec2<f32>(19.0, 3.0)) - 0.5) * 30.0);
    let a = facet(wp / vec2<f32>(56.0, 150.0));
    let b = facet(wp / vec2<f32>(21.0, 34.0) + vec2<f32>(7.3, 2.1));
    let ta = vec2<f32>(fract(a.w * 13.7), fract(a.w * 71.3)) - 0.5;
    let tb = vec2<f32>(fract(b.w * 13.7), fract(b.w * 71.3)) - 0.5;
    let n = normalize(vec3<f32>(
        ta.x * 0.9 + a.x * 1.5 + tb.x * 0.6 + (vn(p * 0.16) - 0.5) * 0.5,
        ta.y * 0.4 + tb.y * 0.7 + b.y * 0.4 - 0.12 + (vn(p * 0.16 + vec2<f32>(9.0, 9.0)) - 0.5) * 0.5,
        0.72));
    let l = normalize(vec3<f32>(-0.72, -0.52, 0.46));
    let diff = clamp(dot(n, l), 0.0, 1.0);

    let shade = mix(rgb(72.0, 36.0, 98.0), base * 0.55, 0.30);
    var col = mix(shade, base * 1.10, smoothstep(0.10, 0.74, diff));
    col = col + rgb(255.0, 226.0, 180.0) * smoothstep(0.80, 1.0, diff) * 0.20;

    // Ledges: a lit lip over a thin shadow, broken up along the bed.
    let broken = smoothstep(0.34, 0.62, vn(vec2<f32>(p.x * 0.028 + bi * 7.0, bi)));
    let lip = smoothstep(0.0, 0.06, bf) * (1.0 - smoothstep(0.08, 0.20, bf));
    let under = smoothstep(0.78, 0.90, bf) * (1.0 - smoothstep(0.96, 1.0, bf));
    col = mix(col, rgb(255.0, 230.0, 196.0), lip * broken * 0.55);
    col = mix(col, rgb(66.0, 26.0, 86.0), under * broken * 0.62);

    // Joints between blocks.
    col = mix(col, rgb(52.0, 20.0, 74.0), (1.0 - smoothstep(0.0, 0.060, a.z)) * 0.72);
    col = mix(col, rgb(70.0, 30.0, 88.0), (1.0 - smoothstep(0.0, 0.05, b.z)) * 0.10 * step(0.55, a.w));
    // Deep gullies that split the face into buttresses.
    let gu = fbm(vec2<f32>(wp.x * 0.019, wp.y * 0.0030 + 2.0));
    col = mix(col, rgb(54.0, 22.0, 84.0), (1.0 - smoothstep(0.012, 0.050, abs(gu - 0.47))) * 0.62);
    col = col + rgb(255.0, 214.0, 160.0) * (1.0 - smoothstep(0.0, 0.035, abs(gu - 0.53))) * 0.22;
    // Fine vertical weathering streaks.
    col = col * (0.86 + 0.28 * vn(vec2<f32>(wp.x * 0.17, wp.y * 0.018)));
    // Lichen speckle.
    col = mix(col, rgb(150.0, 160.0, 120.0), smoothstep(0.70, 0.82, fbm(p * 0.075)) * 0.35);
    return col * (0.90 + 0.20 * vn(p * 0.55));
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let cam = u.params.xy;
    let zoom = 1.0 + 0.016 * u.params.w;
    let pivot = vec2<f32>(540.0, 940.0);
    let p = pivot + (in.uv * DESIGN - pivot) / zoom - cam * vec2<f32>(15.0, 6.0);
    if (p.y < 480.0) { return vec4<f32>(0.0); }
    let aa = DESIGN.x / u.resolution.x;
    let inner = sd_opening(rough(p));
    let d = rock_sd(p);
    let rim = 3.6;
    var acc = vec4<f32>(0.0);

    if (inner < 0.0 && p.y < 1040.0) {
        acc = vec4<f32>(grade(portal(p)) + (h2(p * 0.8) - 0.5) * 0.06, 1.0);
    } else if (d > -aa) {
        // A far ridge, pasted behind the gate with its own paper edge.
        let pb = p + cam * vec2<f32>(7.0, 2.0);
        let peak = abs(fract(pb.x / 310.0 + 0.19) - 0.5) * 2.0;
        let ry = 662.0 + peak * 132.0 + (fbm(vec2<f32>(pb.x * 0.017, 1.7)) - 0.5) * 140.0;
        let in_ridge = smoothstep(-aa, aa, pb.y - ry);
        if (in_ridge > 0.0) {
            var rc = mix(rgb(94.0, 70.0, 142.0), rgb(196.0, 118.0, 152.0), smoothstep(0.0, 190.0, pb.y - ry));
            // Spurs and gullies that run down from the crest.
            let spur = fbm(vec2<f32>(pb.x * 0.046 + (pb.y - ry) * 0.022 + fbm(pb * 0.02) * 1.6, (pb.y - ry) * 0.008));
            rc = rc * (0.34 + 1.30 * spur) * (0.90 + 0.20 * vn(pb * 0.3));
            rc = mix(rc, rgb(246.0, 222.0, 214.0), (1.0 - smoothstep(2.0, 4.0, pb.y - ry)) * 0.85);
            acc = vec4<f32>(grade(rc), in_ridge);
        }
        // Soft drop shadow of the cut-out.
        let ds = rock_sd(p - vec2<f32>(16.0, 18.0));
        acc = over(acc, rgb(22.0, 6.0, 40.0), 0.55 * (1.0 - smoothstep(-6.0, 18.0, ds)));
    }

    if (d > rim + aa) { return acc; }

    var col = rock_color(p);

    // Talus aprons at the foot: soft cones of rubble with downhill streaks.
    let tx = p.x / 172.0 + fbm(vec2<f32>(p.x * 0.004, 5.0)) * 1.3;
    let swell = 0.5 + 0.5 * cos(TAU * tx);
    let scree_y = 892.0 - 40.0 * swell * swell + (fbm(vec2<f32>(p.x * 0.045, 8.0)) - 0.5) * 40.0;
    let scree = smoothstep(-9.0, 12.0, p.y - scree_y);
    if (scree > 0.0) {
        let slope = -sin(TAU * tx);
        var sc = mix(rgb(244.0, 180.0, 142.0), rgb(142.0, 78.0, 124.0), smoothstep(-0.9, 0.9, slope + (fbm(p * 0.03) - 0.5) * 1.4));
        let run = vn(vec2<f32>((p.x - slope * p.y * 0.6) * 0.14, p.y * 0.022));
        sc = sc * (0.76 + 0.44 * run) * (0.82 + 0.36 * vn(p * 0.34));
        sc = mix(sc, rgb(255.0, 230.0, 200.0), smoothstep(0.74, 0.86, vn(p * 0.17 + vec2<f32>(3.0, 1.0))) * 0.60);
        sc = mix(sc, rgb(72.0, 34.0, 94.0), smoothstep(0.72, 0.84, vn(p * 0.17 + vec2<f32>(3.6, 1.5))) * 0.55);
        col = mix(col, sc, scree * 0.90);
    }

    // Rim light on the left faces, shade on the right faces and inside the arch.
    let lit_left = rock_sd(p + vec2<f32>(-24.0, -10.0));
    let lit_right = rock_sd(p + vec2<f32>(28.0, 4.0));
    col = mix(col, col * rgb(112.0, 62.0, 150.0) * 1.25, smoothstep(-4.0, 10.0, lit_right) * 0.62);
    col = col + rgb(255.0, 206.0, 138.0) * smoothstep(-4.0, 10.0, lit_left) * 0.24;
    col = col * (1.0 - 0.38 * (1.0 - smoothstep(0.0, 30.0, inner)) * step(0.0, inner));
    col = col + rgb(255.0, 140.0, 110.0) * 0.30 * (1.0 - smoothstep(2.0, 15.0, inner)) * step(0.0, inner);
    // Haze at the foot.
    col = mix(col, rgb(150.0, 92.0, 140.0), smoothstep(850.0, 990.0, p.y) * 0.45);

    var out = grade(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)));
    out = out + (h2(p * 0.8) - 0.5) * 0.09;
    // Paper edge of the pasted cut-out.
    let paper = rgb(255.0, 238.0, 206.0) * (0.93 + 0.07 * vn(p * 0.3));
    out = mix(out, paper, smoothstep(-rim - aa, -rim + aa, d));
    let alpha = 1.0 - smoothstep(rim - aa, rim + aa, d);
    return over(acc, out, alpha);
}
`
}

// ------------------------------------------------------------------ WGSL: moth
// The outlines and veins are generated from Rhai and prepended as constant arrays.
fn wgsl_moth() {
    `
const SCALE: f32 = 0.94;

// seg_d, sd_fore and sd_hind follow Inigo Quilez's sdSegment and sdPolygon (MIT);
// see the header of this script.
fn seg_d(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let e = b - a;
    let w = p - a;
    return length(w - e * clamp(dot(w, e) / max(dot(e, e), 0.0001), 0.0, 1.0));
}
fn sd_fore(p: vec2<f32>) -> f32 {
    var d = 1e12;
    var s = 1.0;
    var j = FORE_N - 1;
    for (var i = 0; i < FORE_N; i = i + 1) {
        let vi = FORE[i];
        let vj = FORE[j];
        let e = vj - vi;
        let w = p - vi;
        let b = w - e * clamp(dot(w, e) / max(dot(e, e), 0.0001), 0.0, 1.0);
        d = min(d, dot(b, b));
        let c1 = p.y >= vi.y;
        let c2 = p.y < vj.y;
        let c3 = e.x * w.y > e.y * w.x;
        if ((c1 && c2 && c3) || (!c1 && !c2 && !c3)) { s = -s; }
        j = i;
    }
    return s * sqrt(d);
}
fn sd_hind(p: vec2<f32>) -> f32 {
    var d = 1e12;
    var s = 1.0;
    var j = HIND_N - 1;
    for (var i = 0; i < HIND_N; i = i + 1) {
        let vi = HIND[i];
        let vj = HIND[j];
        let e = vj - vi;
        let w = p - vi;
        let b = w - e * clamp(dot(w, e) / max(dot(e, e), 0.0001), 0.0, 1.0);
        d = min(d, dot(b, b));
        let c1 = p.y >= vi.y;
        let c2 = p.y < vj.y;
        let c3 = e.x * w.y > e.y * w.x;
        if ((c1 && c2 && c3) || (!c1 && !c2 && !c3)) { s = -s; }
        j = i;
    }
    return s * sqrt(d);
}
fn vein_fore(p: vec2<f32>) -> f32 {
    var d = 1e6;
    for (var i = 0; i < VFORE_N; i = i + 1) { d = min(d, seg_d(p, VFORE[i].xy, VFORE[i].zw)); }
    return d;
}
fn vein_hind(p: vec2<f32>) -> f32 {
    var d = 1e6;
    for (var i = 0; i < VHIND_N; i = i + 1) { d = min(d, seg_d(p, VHIND[i].xy, VHIND[i].zw)); }
    return d;
}
fn costa_d(p: vec2<f32>) -> f32 {
    var d = 1e6;
    for (var i = 0; i < COSTA_N - 1; i = i + 1) { d = min(d, seg_d(p, COSTA[i], COSTA[i + 1])); }
    return d;
}

// Wing membrane: banded gradient from the root, fine scales and veins.
fn membrane(w: vec2<f32>, d: f32, root: vec2<f32>, reach: f32, vd: f32, aa: f32) -> vec3<f32> {
    let rel = w - root;
    let r = length(rel);
    let th = atan2(rel.y, rel.x);
    let t = clamp(r / reach + (fbm(w * 0.035) - 0.5) * 0.24, 0.0, 1.0);
    var c = mix(rgb(250.0, 228.0, 150.0), rgb(178.0, 228.0, 162.0), smoothstep(0.06, 0.34, t));
    c = mix(c, rgb(84.0, 190.0, 160.0), smoothstep(0.36, 0.64, t));
    c = mix(c, rgb(34.0, 126.0, 140.0), smoothstep(0.66, 0.98, t));
    let inside = -d;
    c = mix(c, rgb(226.0, 244.0, 186.0), smoothstep(8.0, 11.0, inside) * (1.0 - smoothstep(12.0, 17.0, inside)) * 0.8);
    c = mix(c, rgb(178.0, 52.0, 112.0), 1.0 - smoothstep(6.0, 9.0, inside));
    let wave = r + sin(th * 24.0) * 4.0;
    c = mix(c, rgb(250.0, 250.0, 212.0), (1.0 - smoothstep(1.4, 3.6, abs(wave - reach * 0.60))) * 0.72);
    c = mix(c, rgb(112.0, 40.0, 104.0), (1.0 - smoothstep(1.0, 3.0, abs(wave - reach * 0.60 - 5.5))) * 0.55);
    let streak = vn(vec2<f32>(th * 58.0, r * 0.085));
    let fine = vn(w * 0.8);
    c = c * (0.82 + 0.24 * streak + 0.18 * fine);
    // Dusty mottling, a violet sheen and shade where the wing joins the body.
    c = mix(c, rgb(30.0, 92.0, 104.0), smoothstep(0.56, 0.76, fbm(w * 0.085)) * 0.42);
    c = mix(c, rgb(255.0, 250.0, 214.0), smoothstep(0.60, 0.80, fbm(w * 0.06 + vec2<f32>(21.0, 4.0))) * 0.34);
    c = mix(c, rgb(178.0, 134.0, 220.0), smoothstep(0.1, 0.9, sin(r * 0.034 - th * 2.4)) * smoothstep(0.30, 0.75, t) * 0.26);
    c = mix(c, rgb(150.0, 98.0, 70.0), (1.0 - smoothstep(8.0, 66.0, r)) * 0.55);
    c = mix(c, rgb(22.0, 84.0, 94.0), (1.0 - smoothstep(0.7, 1.9 + aa, vd)) * 0.85);
    c = c + rgb(255.0, 244.0, 196.0) * 0.20 * (1.0 - smoothstep(0.5, 2.2, abs(vd - 3.2)));
    return c;
}

// An eyespot that opens and closes like an eye. lid is 0 (open) to 1 (shut).
fn eyespot(base: vec3<f32>, w: vec2<f32>, c: vec2<f32>, rad: f32, lid: f32, aa: f32) -> vec3<f32> {
    let q = w - c;
    let d = length(vec2<f32>(q.x, q.y / 0.90));
    if (d > rad * 1.7) { return base; }
    let th = atan2(q.y, q.x);
    var col = mix(base, rgb(108.0, 34.0, 98.0), (1.0 - smoothstep(rad * 1.22, rad * 1.62, d)) * 0.62);
    col = mix(col, rgb(88.0, 16.0, 76.0), 1.0 - smoothstep(rad * 1.34 - aa, rad * 1.34 + aa, d));
    col = mix(col, rgb(255.0, 240.0, 200.0), 1.0 - smoothstep(rad * 1.20 - aa, rad * 1.20 + aa, d));
    col = mix(col, rgb(30.0, 10.0, 46.0), 1.0 - smoothstep(rad * 1.04 - aa, rad * 1.04 + aa, d));
    var iris = mix(rgb(255.0, 206.0, 70.0), rgb(222.0, 72.0, 36.0), smoothstep(0.55, 0.95, d / rad));
    iris = iris * (0.74 + 0.52 * vn(vec2<f32>(th * 15.0, d * 0.10)));
    col = mix(col, iris, 1.0 - smoothstep(rad * 0.95 - aa, rad * 0.95 + aa, d));
    var blue = mix(rgb(70.0, 190.0, 200.0), rgb(24.0, 30.0, 116.0), smoothstep(0.35, 0.64, d / rad));
    blue = blue * (0.72 + 0.56 * vn(vec2<f32>(th * 22.0, d * 0.16)));
    col = mix(col, blue, 1.0 - smoothstep(rad * 0.64 - aa, rad * 0.64 + aa, d));
    col = mix(col, rgb(10.0, 4.0, 22.0), 1.0 - smoothstep(rad * 0.36 - aa, rad * 0.36 + aa, length(q / vec2<f32>(0.86, 1.08))));
    col = mix(col, rgb(255.0, 255.0, 248.0), 1.0 - smoothstep(rad * 0.15 - aa, rad * 0.15 + aa, length(q - rad * vec2<f32>(-0.24, -0.28))));
    col = mix(col, rgb(210.0, 230.0, 255.0), 1.0 - smoothstep(rad * 0.07 - aa, rad * 0.07 + aa, length(q - rad * vec2<f32>(0.24, 0.22))));
    if (lid > 0.01) {
        // Upper and lower lids meet on a sleeping curve with lashes.
        let x2 = q.x * q.x / rad;
        let meet = rad * 0.40 - 0.34 * x2;
        let upper = mix(-rad * 1.50 - 0.40 * x2, meet, lid);
        let lower = mix(rad * 1.50 - 0.20 * x2, meet, lid);
        let inside = 1.0 - smoothstep(rad * 1.04 - aa, rad * 1.04 + aa, d);
        let cover = inside * max(1.0 - smoothstep(-aa, aa, q.y - upper), smoothstep(-aa, aa, q.y - lower));
        var skin = mix(rgb(248.0, 196.0, 150.0), rgb(196.0, 84.0, 128.0), clamp(0.5 - (q.y - upper) / (rad * 1.1), 0.0, 1.0));
        skin = skin * (0.88 + 0.22 * vn(w * 0.6));
        // A fold above the lash line.
        skin = mix(skin, rgb(112.0, 34.0, 100.0), (1.0 - smoothstep(0.8, 2.4, abs(q.y - (upper - rad * 0.42 - 0.04 * x2)))) * 0.7);
        col = mix(col, skin, cover);
        col = mix(col, rgb(50.0, 8.0, 52.0), inside * (1.0 - smoothstep(2.0, 3.6, abs(q.y - upper))));
        for (var i = -3; i <= 3; i = i + 1) {
            let lx = f32(i) * rad * 0.24;
            let root = vec2<f32>(lx, rad * 0.40 - 0.34 * lx * lx / rad);
            let tip = root + vec2<f32>(lx * 0.34, rad * (0.36 - 0.03 * abs(f32(i))));
            let ld = seg_d(q, root, tip);
            col = mix(col, rgb(50.0, 8.0, 52.0), (1.0 - smoothstep(0.9, 2.2, ld)) * smoothstep(0.75, 1.0, lid));
        }
    }
    return col;
}

// Margin dot.
fn dot_at(c: vec3<f32>, w: vec2<f32>, at: vec2<f32>, rad: f32, aa: f32) -> vec3<f32> {
    var col = mix(c, rgb(88.0, 20.0, 80.0), 1.0 - smoothstep(rad + 2.0 - aa, rad + 2.0 + aa, length(w - at)));
    col = mix(col, rgb(255.0, 242.0, 204.0), 1.0 - smoothstep(rad - aa, rad + aa, length(w - at)));
    return col;
}

fn over(dst: vec4<f32>, c: vec3<f32>, a: f32) -> vec4<f32> {
    let oa = a + dst.a * (1.0 - a);
    let oc = (c * a + dst.rgb * dst.a * (1.0 - a)) / max(oa, 0.0001);
    return vec4<f32>(oc, oa);
}

// Furry body parts: approximate distance to an ellipse with a ragged edge.
fn fur_ellipse(m: vec2<f32>, c: vec2<f32>, rad: vec2<f32>, fur: f32) -> f32 {
    let q = m - c;
    let e = (length(q / rad) - 1.0) * min(rad.x, rad.y);
    let th = atan2(q.y / rad.y, q.x / rad.x);
    return e - (vn(vec2<f32>(th * 26.0, length(q) * 0.16)) - 0.45) * fur;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let cam = u.params.xy;
    let lt = u.params.z;
    let push = u.params.w;
    // Four wing beats in each loop and one blink.
    let beat = (1.0 - cos(TAU * lt * 4.0)) * 0.5;
    let f = 1.0 - 0.38 * beat;
    let lid = clamp(1.6 * (1.0 - abs(lt - 0.56) / 0.07), 0.0, 1.0);
    let bob = sin(TAU * lt * 4.0 + 1.2) * 7.0 - sin(1.2) * 7.0;
    let scale = SCALE * (1.0 + 0.025 * push);
    let center = vec2<f32>(540.0 + cam.x * 22.0, 455.0 + cam.y * 8.0 + bob);
    let p = in.uv * DESIGN;
    let m = (p - center) / scale;
    if (abs(m.x) > 320.0 || m.y < -230.0 || m.y > 300.0) { return vec4<f32>(0.0); }
    let aa = DESIGN.x / u.resolution.x / scale * 0.9;

    // Undo the wing beat: fold back the width and drop the lifted tips.
    let side = select(1.0, -1.0, m.x < 0.0);
    let wx = abs(m.x) / f;
    let w = vec2<f32>(wx, m.y + (1.0 - f) * wx * 0.42);
    let k = mix(f, 1.0, 0.5);
    let sf = sd_fore(w);
    let sh = sd_hind(w);
    let df = sf * k;
    let dh = sh * k;
    let d_ab = fur_ellipse(m, vec2<f32>(0.0, 32.0), vec2<f32>(20.0, 72.0), 5.0);
    let d_th = fur_ellipse(m, vec2<f32>(0.0, -30.0), vec2<f32>(23.0, 38.0), 13.0);
    let d_hd = length(m - vec2<f32>(0.0, -68.0)) - 17.0;
    let d_body = min(min(d_ab, d_th), d_hd);
    let d_all = min(min(df, dh), d_body);

    var acc = vec4<f32>(0.0);
    let border = 7.0 + (vn(m * 0.12) - 0.5) * 3.0;
    // Drop shadow of the pasted cut-out.
    if (d_all > border - aa) {
        let ms = m - vec2<f32>(17.0, 24.0);
        let sx = abs(ms.x) / f;
        let ws = vec2<f32>(sx, ms.y + (1.0 - f) * sx * 0.42);
        let ds = min(sd_fore(ws), sd_hind(ws)) * k;
        acc = over(acc, rgb(16.0, 3.0, 34.0), 0.55 * (1.0 - smoothstep(-6.0, 20.0, ds)));
    }
    // Paper border.
    let paper = rgb(255.0, 240.0, 207.0) * (0.92 + 0.10 * vn(m * 0.45));
    let d_paper = min(min(df, dh) - border, d_body - 3.0);
    acc = over(acc, paper, 1.0 - smoothstep(-aa, aa, d_paper));

    // Light falls from the upper left, so the right wing darkens as it folds.
    let wing_light = 1.0 - beat * (0.06 + 0.14 * max(side, 0.0));

    // Hindwing.
    let ch = 1.0 - smoothstep(-aa, aa, dh);
    if (ch > 0.0) {
        var c = membrane(w, sh, vec2<f32>(8.0, 4.0), 205.0, vein_hind(w), aa);
        // Rosy tails.
        c = mix(c, rgb(202.0, 92.0, 132.0), smoothstep(150.0, 228.0, w.y) * 0.75 * smoothstep(5.0, 11.0, -sh));
        c = eyespot(c, w, vec2<f32>(86.0, 58.0), 27.0, lid, aa);
        // Shadow cast by the forewing.
        c = c * (1.0 - 0.36 * (1.0 - smoothstep(-2.0, 14.0, sd_fore(w - vec2<f32>(5.0, 13.0)))));
        acc = over(acc, grade(clamp(c * wing_light, vec3<f32>(0.0), vec3<f32>(1.0))), ch);
    }

    // Forewing.
    let cf = 1.0 - smoothstep(-aa, aa, df);
    if (cf > 0.0) {
        var c = membrane(w, sf, vec2<f32>(8.0, -30.0), 270.0, vein_fore(w), aa);
        // Maroon leading edge with a coral pinstripe.
        let cd = costa_d(w);
        c = mix(c, rgb(246.0, 120.0, 84.0), 1.0 - smoothstep(14.0 - aa, 14.0 + aa, cd));
        c = mix(c, rgb(112.0, 24.0, 90.0) * (0.8 + 0.4 * vn(w * 0.5)), 1.0 - smoothstep(10.5 - aa, 10.5 + aa, cd));
        c = eyespot(c, w, vec2<f32>(150.0, -76.0), 31.0, lid, aa);
        c = dot_at(c, w, vec2<f32>(243.0, -122.0), 5.0, aa);
        c = dot_at(c, w, vec2<f32>(222.0, -91.0), 5.0, aa);
        c = dot_at(c, w, vec2<f32>(203.0, -63.0), 4.5, aa);
        c = dot_at(c, w, vec2<f32>(188.0, -35.0), 4.0, aa);
        c = dot_at(c, w, vec2<f32>(169.0, -14.0), 3.5, aa);
        c = dot_at(c, w, vec2<f32>(143.0, -1.0), 3.0, aa);
        acc = over(acc, grade(clamp(c * wing_light, vec3<f32>(0.0), vec3<f32>(1.0))), cf);
    }

    // Shadow of the body on the wings.
    let body_shadow = 1.0 - smoothstep(-2.0, 16.0, min(length((m - vec2<f32>(9.0, 46.0)) / vec2<f32>(23.0, 80.0)) - 1.0, 9.0) * 23.0);
    if (min(df, dh) < 0.0) { acc = vec4<f32>(acc.rgb * (1.0 - 0.34 * body_shadow), acc.a); }

    // Abdomen: furry rings.
    let c_ab = 1.0 - smoothstep(-aa, aa, d_ab);
    if (c_ab > 0.0) {
        let ring = sin((m.y - m.x * m.x * 0.018) * 0.42 + (vn(m * 0.3) - 0.5) * 1.4);
        var c = mix(rgb(64.0, 14.0, 70.0), rgb(246.0, 154.0, 58.0), smoothstep(-0.15, 0.45, ring));
        c = mix(c, rgb(255.0, 224.0, 160.0), smoothstep(0.75, 1.0, ring) * 0.7);
        c = c * (1.14 - pow(abs(m.x + 6.0) / 25.0, 2.0) * 0.62);
        c = c * (0.70 + 0.60 * vn(vec2<f32>(m.x * 0.9 + m.y * sign(m.x) * 0.25, m.y * 0.20)));
        acc = over(acc, grade(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0))), c_ab);
    }
    // Thorax: long pale fur.
    let c_th = 1.0 - smoothstep(-aa * 2.0, aa * 2.0, d_th);
    if (c_th > 0.0) {
        let q = m - vec2<f32>(0.0, -40.0);
        let th = atan2(q.y, q.x);
        let strand = vn(vec2<f32>(th * 30.0, length(q) * 0.10));
        let tuft = vn(m * 0.55);
        var c = mix(rgb(206.0, 124.0, 130.0), rgb(255.0, 247.0, 220.0), smoothstep(0.22, 0.74, strand * 0.65 + tuft * 0.35));
        c = c * (1.08 - 0.45 * clamp((m.x + 4.0) / 28.0, 0.0, 1.0));
        acc = over(acc, grade(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0))), c_th);
    }
    // Head and compound eyes.
    let c_hd = 1.0 - smoothstep(-aa, aa, d_hd);
    if (c_hd > 0.0) {
        let c = rgb(94.0, 34.0, 92.0) * (0.7 + 0.6 * vn(m * 0.6));
        acc = over(acc, grade(c), c_hd);
    }
    for (var i = 0; i < 2; i = i + 1) {
        let e = vec2<f32>(select(-11.0, 11.0, i == 1), -70.0);
        let de = length(m - e) - 8.5;
        let ce = 1.0 - smoothstep(-aa, aa, de);
        if (ce > 0.0) {
            var c = rgb(16.0, 6.0, 30.0) + rgb(60.0, 90.0, 120.0) * step(0.62, vn(m * 0.9)) * 0.6;
            c = mix(c, rgb(255.0, 255.0, 250.0), 1.0 - smoothstep(1.6, 3.0, length(m - e - vec2<f32>(-2.5, -3.0))));
            acc = over(acc, grade(c), ce);
        }
    }

    if (acc.a < 0.002) { return vec4<f32>(0.0); }
    return vec4<f32>(acc.rgb + (h2(m * 0.9) - 0.5) * 0.06, acc.a);
}
`
}

// ------------------------------------------------------------------ WGSL: meadow
fn wgsl_meadow() {
    `
const LAYERS: i32 = 19;

fn horizon(x: f32) -> f32 {
    return 934.0 + 16.0 * sin(x * 0.0061 + 1.3) + (fbm(vec2<f32>(x * 0.012, 3.0)) - 0.5) * 38.0
        - 34.0 * smoothstep(230.0, 540.0, abs(x - 540.0));
}

// q is the offset from the flower head in flower radii, aa the size of one pixel.
fn flower(q: vec2<f32>, kind: i32, rnd: f32, aa: f32) -> vec4<f32> {
    if (kind == 3 || kind == 6) {
        // Lupine or paintbrush spike made of florets.
        let y = q.y;
        if (y < -2.0 || y > 1.05 || abs(q.x) > 0.95) { return vec4<f32>(0.0); }
        let half_w = 0.08 + 0.52 * smoothstep(-2.0, 0.3, y);
        let gy = y * 3.6 + rnd * 7.0 + (vn(q * 5.0 + rnd * 31.0) - 0.5) * 0.7;
        let row = floor(gy);
        let shift = 0.5 * (row - 2.0 * floor(row * 0.5));
        let gx = q.x * 3.2 + shift + (vn(q * 4.0 + rnd * 17.0) - 0.5) * 0.7;
        let cell = floor(gx);
        let f = vec2<f32>(fract(gx) - 0.5, fract(gy) - 0.5);
        let dd = length(f * vec2<f32>(1.0, 1.15));
        if (abs((cell + 0.5 - shift) / 3.2) > half_w) { return vec4<f32>(0.0); }
        let cov = 1.0 - smoothstep(0.58 - aa * 3.0, 0.58 + aa * 3.0, dd);
        let high = 1.0 - smoothstep(-1.9, 0.6, y);
        let v = h2(vec2<f32>(cell + rnd * 90.0, row));
        var c = mix(rgb(52.0, 30.0, 148.0), rgb(140.0, 84.0, 218.0), v);
        if (rnd > 0.7) { c = mix(rgb(132.0, 22.0, 124.0), rgb(228.0, 100.0, 180.0), v); }
        if (kind == 6) { c = mix(rgb(176.0, 14.0, 34.0), rgb(250.0, 96.0, 46.0), v); }
        c = mix(c, rgb(244.0, 214.0, 250.0), high * 0.55);
        // Each floret has a lit hood and a pale throat.
        c = c * (1.22 - 1.05 * max(f.y + 0.10, 0.0)) * (1.0 - 0.34 * max(q.x, 0.0));
        c = mix(c, rgb(255.0, 240.0, 232.0), (1.0 - smoothstep(0.08, 0.18, length(f - vec2<f32>(0.0, 0.06)))) * 0.6);
        return vec4<f32>(c, cov);
    }

    // Each head is turned and tipped a little differently.
    var squash = 0.58 + 0.34 * fract(rnd * 7.31);
    let tilt = (fract(rnd * 13.7) - 0.5) * 0.9;
    let ct = cos(tilt);
    let st = sin(tilt);
    let t = vec2<f32>(q.x * ct + q.y * st, q.y * ct - q.x * st);
    let s = vec2<f32>(t.x, t.y / squash);
    let r = length(s);
    if (r > 1.18) { return vec4<f32>(0.0); }
    let th = atan2(s.y, s.x) + rnd * TAU;
    var edge = 1.0;
    var c = vec3<f32>(0.0);
    // Uneven petal lengths.
    let ragged = (vn(vec2<f32>(th * 2.3, rnd * 91.0)) - 0.5) * 0.20;
    if (kind == 0) {
        let pet = abs(cos(th * 7.5));
        edge = 0.46 + 0.54 * pow(pet, 0.40);
        c = mix(rgb(202.0, 172.0, 196.0), rgb(255.0, 248.0, 226.0), smoothstep(0.25, 0.8, r));
        c = c * (0.70 + 0.30 * smoothstep(0.0, 0.55, pet));
        if (r < 0.30) { c = mix(rgb(255.0, 198.0, 30.0), rgb(180.0, 80.0, 6.0), h2(floor(s * 14.0)) * 0.6 + r); }
    } else if (kind == 1) {
        let pet = abs(cos(th * 2.5));
        edge = 0.76 + 0.24 * pow(pet, 0.5);
        c = mix(rgb(176.0, 12.0, 26.0), rgb(255.0, 108.0, 26.0), smoothstep(0.2, 0.95, r));
        c = c * (0.62 + 0.38 * smoothstep(0.0, 0.45, pet)) * (0.90 + 0.20 * abs(cos(th * 17.0)));
        if (r < 0.30) { c = select(rgb(40.0, 8.0, 46.0), rgb(255.0, 200.0, 70.0), r > 0.18 && h2(floor(s * 16.0)) > 0.55); }
    } else if (kind == 2) {
        edge = 0.50 + 0.50 * pow(abs(sin(th * 7.0)), 0.7) - 0.12 * abs(sin(th * 21.0));
        c = mix(rgb(20.0, 28.0, 128.0), rgb(88.0, 148.0, 255.0), smoothstep(0.1, 0.95, r));
        c = c * (0.75 + 0.42 * abs(cos(th * 14.0)));
        if (r < 0.26) { c = mix(rgb(72.0, 20.0, 118.0), rgb(190.0, 100.0, 210.0), h2(floor(s * 15.0))); }
    } else if (kind == 4) {
        let pet = abs(cos(th * 4.0));
        edge = 0.66 + 0.34 * pow(pet, 0.55);
        c = mix(rgb(160.0, 16.0, 100.0), rgb(255.0, 146.0, 188.0), smoothstep(0.2, 1.0, r));
        c = c * (0.66 + 0.34 * smoothstep(0.0, 0.45, pet)) * (0.86 + 0.28 * abs(cos(th * 24.0)));
        if (r < 0.22) { c = mix(rgb(255.0, 214.0, 50.0), rgb(170.0, 90.0, 10.0), h2(floor(s * 18.0))); }
    } else {
        // Black-eyed susan: drooping yellow rays around a dark cone.
        let pet = abs(cos(th * 6.0 + vn(vec2<f32>(th * 1.7, rnd * 33.0)) * 2.0));
        edge = 0.40 + 0.66 * pow(pet, 0.55);
        c = mix(rgb(232.0, 116.0, 4.0), rgb(255.0, 224.0, 62.0), smoothstep(0.30, 0.80, r));
        c = c * (0.72 + 0.28 * smoothstep(0.0, 0.5, pet)) * (0.90 + 0.18 * abs(cos(th * 38.0)));
        let cone = length(s - vec2<f32>(0.0, -0.08));
        if (cone < 0.36) {
            c = mix(rgb(40.0, 14.0, 34.0), rgb(150.0, 72.0, 30.0), (1.0 - smoothstep(0.0, 0.36, length(s - vec2<f32>(-0.10, -0.20)))) * (0.4 + 0.6 * h2(floor(s * 19.0))));
        }
    }
    // Light from the upper left and grain within the petals.
    c = c * (1.06 - 0.20 * s.y - 0.12 * s.x) * (0.84 + 0.32 * vn(q * 9.0 + rnd * 50.0));
    edge = edge + ragged;
    let cov = 1.0 - smoothstep(edge - aa * 1.4, edge + aa * 1.4, r);
    return vec4<f32>(c, cov);
}

fn pick_kind(patch_v: f32, pick: f32) -> i32 {
    var kinds = array<i32, 10>(1, 0, 2, 3, 5, 4, 1, 0, 6, 3);
    if (pick < 0.60) {
        return kinds[i32(clamp(patch_v * 2.1 - 0.55, 0.0, 0.999) * 10.0)];
    }
    return kinds[i32(fract(pick * 17.31) * 9.999)];
}

fn over(acc: vec4<f32>, c: vec3<f32>, a: f32) -> vec4<f32> {
    let k = (1.0 - acc.a) * a;
    return vec4<f32>(acc.rgb + c * k, acc.a + k);
}

// Tall seed stalks that stand in front of everything.
fn stalks(p: vec2<f32>, wind: f32, px: f32, start: vec4<f32>) -> vec4<f32> {
    var acc = start;
    if (p.y < 1040.0) { return acc; }
    let cw = 58.0;
    let n0 = floor(p.x / cw);
    for (var j = -1; j <= 1; j = j + 1) {
        let n = n0 + f32(j);
        let id = vec2<f32>(n, 4111.0);
        let r1 = h2(id);
        if (r1 < 0.52) { continue; }
        let r2 = h2(id + 17.0);
        let r3 = h2(id + 29.0);
        let top = 1105.0 + 150.0 * r2 + 70.0 * (1.0 - smoothstep(120.0, 420.0, abs(n * cw - 540.0)));
        let t = (1390.0 - p.y) / (1390.0 - top);
        if (t < 0.0 || t > 1.04) { continue; }
        let lean = (r3 - 0.5) * 90.0 + sin(wind + n * 1.7) * 9.0;
        let xs = (n + 0.5 + (r2 - 0.5) * 0.7) * cw + lean * t * t;
        var col = select(rgb(236.0, 196.0, 116.0), rgb(166.0, 188.0, 120.0), r3 > 0.6);
        // Seed head: paired grains up the last third.
        let gy = (p.y - top) / 13.0;
        if (gy > 0.0 && gy < 7.0) {
            let row = floor(gy);
            for (var sd = -1; sd <= 1; sd = sd + 2) {
                let gc = vec2<f32>(xs + f32(sd) * (4.0 + row * 0.5), top + (row + 0.5) * 13.0);
                let g = p - gc;
                let ang = f32(sd) * 0.55;
                let gr = vec2<f32>(g.x * cos(ang) + g.y * sin(ang), g.y * cos(ang) - g.x * sin(ang));
                let e = length(gr / vec2<f32>(3.6, 9.0));
                let cov = 1.0 - smoothstep(0.85, 1.12, e);
                acc = over(acc, col * (1.14 - 0.38 * e + 0.08 * f32(-sd)), cov);
            }
        }
        let cov = 1.0 - smoothstep(1.4, 1.4 + px, abs(p.x - xs));
        if (p.y > top) { acc = over(acc, col * (0.55 + 0.45 * t), cov); }
    }
    return acc;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let cam = u.params.xy;
    let loop_t = u.params.z;
    let zoom_t = u.params.w;
    let p0 = in.uv * DESIGN;
    if (p0.y < 800.0) { return vec4<f32>(0.0); }
    let px = DESIGN.x / u.resolution.x;
    let wind = TAU * loop_t * 2.0;
    var acc = stalks(p0 - cam * vec2<f32>(64.0, 10.0), wind, px, vec4<f32>(0.0));

    // Front to back.
    for (var li = LAYERS - 1; li >= 0; li = li - 1) {
        let fl = f32(li);
        let d = fl / f32(LAYERS - 1);
        let zoom = 1.0 + zoom_t * (0.008 + 0.050 * d);
        let pivot = vec2<f32>(540.0, 900.0);
        var p = pivot + (p0 - pivot) / zoom;
        p = p - cam * vec2<f32>(9.0 + 44.0 * d * d, 4.0 + 7.0 * d);
        let s = mix(7.0, 44.0, pow(d, 1.35));
        let hz = horizon(p.x + fl * 371.0 * min(fl, 1.0));
        let base = hz + pow(d, 1.45) * (1362.0 - hz) + s * 0.25;
        if (p.y < base - s * 4.6) { continue; }
        let haze = (1.0 - smoothstep(0.0, 0.55, d)) * 0.44;
        let haze_col = rgb(242.0, 164.0, 160.0);

        // Flower heads, two interleaved rows.
        let w = s * 1.75;
        for (var row = 0; row < 2; row = row + 1) {
            let fr = f32(row);
            let xx = p.x + fr * w * 0.5 + fl * 97.0;
            let n0 = floor(xx / w);
            for (var j = -1; j <= 1; j = j + 1) {
                let n = n0 + f32(j);
                let id = vec2<f32>(n, fl * 7.0 + fr * 131.0);
                let r1 = h2(id);
                let r2 = h2(id + vec2<f32>(19.0, 5.0));
                let r3 = h2(id + vec2<f32>(3.0, 47.0));
                let r4 = h2(id + vec2<f32>(71.0, 23.0));
                // Bare patches let the dark foliage through.
                let bare = vn(vec2<f32>(n * w * 0.011, fl * 1.7 + 40.0));
                if (r4 < 0.10 + 0.55 * smoothstep(0.55, 0.80, bare)) { continue; }
                let patch_v = fbm(vec2<f32>(n * w * 0.0062, fl * 0.33 + fr * 0.2));
                let kind = pick_kind(patch_v, h2(id + vec2<f32>(53.0, 61.0)));
                var fs = s * (0.48 + 0.78 * r3 * r3);
                if (kind == 0) { fs = fs * 0.90; }
                if (kind == 5) { fs = fs * 0.86; }
                if (kind == 3 || kind == 6) { fs = fs * 0.86; }
                let sway = sin(wind + r1 * TAU + n * 0.21) * s * 0.11;
                var cx = (n + 0.5 + (r1 - 0.5) * 0.85) * w + sway;
                var cy = base - s * (0.12 + 1.35 * r2) - fr * s * 0.35;
                if (kind == 3 || kind == 6) { cy = cy - s * 0.55; }
                let q = vec2<f32>(xx - cx, p.y - cy) / fs;
                let f = flower(q, kind, r4, px / zoom / fs);
                if (f.a > 0.001) {
                    var c = f.rgb * (0.86 + 0.28 * vn(p * (5.0 / s) + id));
                    c = mix(c, haze_col, haze);
                    acc = over(acc, c, f.a);
                }
                // Shade thrown by the head on whatever lies behind it.
                let shq = (q - vec2<f32>(0.24, 0.34)) / vec2<f32>(1.0, 0.82);
                let shd = (1.0 - smoothstep(0.55, 1.15, length(shq))) * 0.46;
                acc = over(acc, mix(rgb(16.0, 8.0, 42.0), haze_col, haze), shd);
                // Stem and one leaf.
                let h = (base + s - p.y) / max(base + s - cy, 1.0);
                if (h > 0.0 && h < 1.0) {
                    let sx = cx - sway * (1.0 - h * h) + (r3 - 0.5) * s * 0.5 * (1.0 - h) * h;
                    let sc = 1.0 - smoothstep(s * 0.05, s * 0.05 + px, abs(xx - sx));
                    acc = over(acc, mix(rgb(62.0, 110.0, 44.0), haze_col, haze), sc);
                    let sg = sign(r1 - 0.5);
                    let lq = vec2<f32>(xx - sx - sg * s * 0.28, p.y - mix(base + s, cy, 0.45)) / s;
                    let lr = vec2<f32>(lq.x * 0.86 + lq.y * 0.5 * sg, -lq.x * 0.5 * sg + lq.y * 0.86);
                    let le = length(lr * vec2<f32>(2.9, 7.5));
                    let lc = 1.0 - smoothstep(0.9, 1.05, le);
                    let leaf = mix(rgb(54.0, 108.0, 58.0), rgb(146.0, 176.0, 66.0), step(0.0, lr.y));
                    acc = over(acc, mix(leaf, haze_col, haze), lc);
                }
            }
            if (acc.a > 0.995) { break; }
        }

        // Grass blades.
        if (acc.a < 0.995) {
            let gw = s * 0.42;
            let gx = p.x + fl * 53.0;
            let g0 = floor(gx / gw);
            for (var j = -2; j <= 2; j = j + 1) {
                let n = g0 + f32(j);
                let id = vec2<f32>(n, fl * 11.0 + 900.0);
                let r1 = h2(id);
                let r2 = h2(id + vec2<f32>(7.0, 13.0));
                let r3 = h2(id + vec2<f32>(23.0, 2.0));
                let height = s * (0.6 + 1.9 * r2 * r2);
                let t = (base + s * 0.5 - p.y) / height;
                if (t <= 0.0 || t >= 1.0) { continue; }
                let lean = (r3 - 0.5) * s * 1.5 + sin(wind + n * 0.3 + r1) * s * 0.16;
                let xl = (n + r1) * gw + lean * t * t;
                let half_w = s * 0.095 * (1.0 - t) + 0.25;
                let cov = 1.0 - smoothstep(half_w - px * 0.5, half_w + px * 0.5, abs(gx - xl));
                var c = mix(rgb(22.0, 80.0, 74.0), rgb(146.0, 168.0, 46.0), r2);
                if (r3 > 0.84) { c = rgb(232.0, 182.0, 76.0); }
                c = c * (0.45 + 0.90 * t);
                acc = over(acc, mix(c, haze_col, haze), cov);
            }
        }

        // Dense foliage under the heads, speckled with tiny blossoms.
        if (acc.a < 0.995) {
            let top = base - s * 0.20 + (vn(vec2<f32>(p.x / s * 1.6, fl * 9.0)) - 0.5) * s * 1.0
                      + (vn(vec2<f32>(p.x / s * 5.0, fl * 5.0)) - 0.5) * s * 0.55;
            let cov = smoothstep(top - px, top + px, p.y);
            if (cov > 0.0) {
                let leafy = facet2(p / (s * vec2<f32>(0.22, 0.34)) + vec2<f32>(fl * 13.0, 0.0));
                var c = mix(rgb(8.0, 30.0, 46.0), rgb(52.0, 104.0, 48.0), leafy);
                c = mix(c, rgb(140.0, 150.0, 42.0), smoothstep(0.60, 0.9, vn(p * (3.0 / s) + vec2<f32>(4.0, fl))));
                let dp = p / (s * 0.23) + vec2<f32>(fl * 41.0, 0.0);
                let cell = floor(dp);
                let pick = h2(cell);
                if (pick > 0.88) {
                    let dot_d = length(fract(dp) - 0.5);
                    var dc = rgb(255.0, 236.0, 196.0);
                    if (pick > 0.92) { dc = rgb(255.0, 176.0, 28.0); }
                    if (pick > 0.95) { dc = rgb(236.0, 56.0, 40.0); }
                    if (pick > 0.975) { dc = rgb(126.0, 92.0, 226.0); }
                    c = mix(c, dc, 1.0 - smoothstep(0.28, 0.44, dot_d));
                }
                acc = over(acc, mix(c, haze_col, haze), cov);
            }
        }
        if (acc.a > 0.995) { break; }
    }

    if (acc.a < 0.001) { return vec4<f32>(0.0); }
    var col = acc.rgb / acc.a;
    // Drifting patches of sun and cloud shadow.
    let sun = smoothstep(0.32, 0.68, fbm(p0 * vec2<f32>(0.0046, 0.0095) + vec2<f32>(3.0, 8.0)));
    col = col * mix(vec3<f32>(0.78, 0.76, 0.94), vec3<f32>(1.26, 1.18, 1.02), sun);
    // The bottom corners fall into shade.
    col = col * (1.0 - 0.30 * smoothstep(1150.0, 1350.0, p0.y) * smoothstep(250.0, 560.0, abs(p0.x - 540.0)));
    var out = grade(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)));
    out = out + (h2(p0 * 0.85) - 0.5) * 0.10;
    return vec4<f32>(out, acc.a);
}

// Soft cellular value used for overlapping leaves.
fn facet2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    var f1 = 9.0;
    var v = 0.0;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let g = vec2<f32>(f32(x), f32(y));
            let o = vec2<f32>(h2(i + g), h2(i + g + vec2<f32>(37.0, 91.0)));
            let rv = g + o - f;
            let d = dot(rv, rv);
            if (d < f1) { f1 = d; v = h2(i + g + vec2<f32>(5.0, 13.0)) * 0.7 + 0.3 * clamp(0.5 + rv.y, 0.0, 1.0); }
        }
    }
    return v;
}
`
}

// ------------------------------------------------------------------ WGSL: print overlay
fn wgsl_overlay() {
    `
@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let p = in.uv * DESIGN;
    let seed = floor(u.params.z * 60.0);

    // Ragged paper margin.
    let inset = min(min(p.x, DESIGN.x - p.x), min(p.y, DESIGN.y - p.y));
    let edge = 22.0 + (vn(p * 0.09) - 0.5) * 5.0 + (vn(p * 0.45) - 0.5) * 2.5;
    let aa = DESIGN.x / u.resolution.x;
    let margin = 1.0 - smoothstep(edge - aa, edge + aa, inset);
    if (margin > 0.001) {
        let paper = rgb(243.0, 229.0, 196.0) * (0.95 + 0.07 * fbm(p * 0.06)) + (h2(p) - 0.5) * 0.05;
        return vec4<f32>(paper, margin);
    }

    // Vignette, halftone screen, fibres and grain.
    let c = (in.uv - 0.5) * vec2<f32>(1.0, 1.15);
    let vig = smoothstep(0.36, 0.80, length(c)) * 0.42;
    var col = rgb(30.0, 8.0, 46.0);
    var a = vig;

    let rot = vec2<f32>(p.x + p.y, p.x - p.y) * 0.7071;
    let cell = fract(rot / 6.5) - 0.5;
    let screen = (1.0 - smoothstep(0.18, 0.36, length(cell))) * 0.075;
    col = mix(col, rgb(52.0, 12.0, 60.0), 0.5);
    a = a + screen * (1.0 - a);

    let g = h2(floor(p / 1.6) + vec2<f32>(seed * 17.0, seed * 31.0)) - 0.5;
    let fibre = vn(p * vec2<f32>(0.04, 0.55)) - 0.5;
    var light = g * 0.18 + fibre * 0.07;
    // Dust specks left by the press.
    let dc = floor(p / 46.0);
    if (h2(dc + 61.0) > 0.90) {
        let o = vec2<f32>(h2(dc + 2.0), h2(dc + 8.0)) * 0.8 + 0.1;
        let dd = length(p / 46.0 - dc - o) * 46.0;
        light = light + (1.0 - smoothstep(0.8, 2.6, dd)) * 0.55;
    }
    let tone = select(rgb(20.0, 6.0, 30.0), rgb(255.0, 242.0, 214.0), light > 0.0);
    let la = abs(light);
    let out_a = la + a * (1.0 - la);
    let out_c = (tone * la + col * a * (1.0 - la)) / max(out_a, 0.0001);
    return vec4<f32>(out_c, out_a);
}
`
}

// ------------------------------------------------------------------ moth geometry
// Shapes are ["M", x, y] and ["C", x1, y1, x2, y2, x, y] commands, with x measured
// outward from the body. The shader mirrors them for the two sides.
fn forewing() {
    [
        ["M", 8.0, -44.0],
        ["C", 60.0, -122.0, 158.0, -168.0, 250.0, -150.0],
        ["C", 278.0, -143.0, 272.0, -112.0, 244.0, -88.0],
        ["C", 214.0, -62.0, 204.0, -18.0, 170.0, 0.0],
        ["C", 126.0, 22.0, 60.0, 12.0, 10.0, 0.0],
    ]
}

fn hindwing() {
    [
        ["M", 10.0, -6.0],
        ["C", 74.0, -16.0, 152.0, 4.0, 160.0, 52.0],
        ["C", 168.0, 96.0, 134.0, 118.0, 108.0, 118.0],
        ["C", 100.0, 150.0, 128.0, 178.0, 140.0, 214.0],
        ["C", 146.0, 236.0, 122.0, 244.0, 112.0, 228.0],
        ["C", 96.0, 200.0, 74.0, 160.0, 62.0, 126.0],
        ["C", 30.0, 106.0, 8.0, 64.0, 6.0, 20.0],
    ]
}

// Flatten the curves into `n` points per segment.
fn flat(cmds, n) {
    let pts = [];
    let cx = 0.0;
    let cy = 0.0;
    for c in cmds {
        if c[0] == "M" {
            cx = c[1];
            cy = c[2];
            pts.push([cx, cy]);
        } else {
            for i in 1..(n + 1) {
                let t = i.to_float() / n.to_float();
                let u = 1.0 - t;
                let x = u * u * u * cx + 3.0 * u * u * t * c[1] + 3.0 * u * t * t * c[3] + t * t * t * c[5];
                let y = u * u * u * cy + 3.0 * u * u * t * c[2] + 3.0 * u * t * t * c[4] + t * t * t * c[6];
                pts.push([x, y]);
            }
            cx = c[5];
            cy = c[6];
        }
    }
    pts
}

fn wgsl_points(name, pts) {
    let items = [];
    for p in pts {
        items.push("vec2<f32>(" + p[0] + ", " + p[1] + ")");
    }
    let ty = "array<vec2<f32>, " + pts.len() + ">";
    let body = "";
    for i in 0..items.len() {
        if i > 0 { body += ", "; }
        body += items[i];
    }
    "const " + name + "_N: i32 = " + pts.len() + ";\nvar<private> " + name + ": " + ty + " = " + ty + "(" + body + ");\n"
}

// Veins as segments (ax, ay, bx, by).
fn wgsl_segments(name, curves, n) {
    let body = "";
    let count = 0;
    for c in curves {
        let pts = flat(c, n);
        for i in 0..(pts.len() - 1) {
            if count > 0 { body += ", "; }
            body += "vec4<f32>(" + pts[i][0] + ", " + pts[i][1] + ", " + pts[i + 1][0] + ", " + pts[i + 1][1] + ")";
            count += 1;
        }
    }
    let ty = "array<vec4<f32>, " + count + ">";
    "const " + name + "_N: i32 = " + count + ";\nvar<private> " + name + ": " + ty + " = " + ty + "(" + body + ");\n"
}

fn moth_tables() {
    let fore_veins = [];
    for v in [[236.0, -140.0], [234.0, -100.0], [198.0, -40.0], [160.0, -6.0], [96.0, 6.0]] {
        fore_veins.push([["M", 12.0, -26.0], ["C", v[0] * 0.35, v[1] * 0.45 - 30.0, v[0] * 0.7, v[1] * 0.85 - 6.0, v[0], v[1]]]);
    }
    fore_veins.push([["M", 70.0, -74.0], ["C", 110.0, -112.0, 160.0, -134.0, 196.0, -146.0]]);
    let hind_veins = [];
    for v in [[150.0, 34.0], [142.0, 84.0], [108.0, 112.0], [126.0, 220.0], [58.0, 104.0]] {
        hind_veins.push([["M", 12.0, 2.0], ["C", v[0] * 0.4, v[1] * 0.2, v[0] * 0.75, v[1] * 0.65, v[0], v[1]]]);
    }
    let costa = [["M", 8.0, -44.0], ["C", 60.0, -122.0, 158.0, -168.0, 250.0, -150.0]];
    wgsl_points("FORE", flat(forewing(), 9))
        + wgsl_points("HIND", flat(hindwing(), 9))
        + wgsl_segments("VFORE", fore_veins, 6)
        + wgsl_segments("VHIND", hind_veins, 6)
        + wgsl_points("COSTA", flat(costa, 10))
}

// Feathery antennae: a curved shaft with barbs, drawn around the moth's origin.
fn antennae(wig) {
    let out = scene();
    for side in [-1.0, 1.0] {
        let p0x = 7.0 * side;
        let p1x = 26.0 * side;
        let p2x = (80.0 + wig) * side;
        let p0y = -80.0;
        let p1y = -158.0;
        let p2y = -188.0 + wig * 0.4;
        let shaft = "M " + p0x + " " + p0y + " Q " + p1x + " " + p1y + " " + p2x + " " + p2y;
        let barbs = "";
        for i in 3..19 {
            let t = i.to_float() / 18.0;
            let u = 1.0 - t;
            let x = u * u * p0x + 2.0 * u * t * p1x + t * t * p2x;
            let y = u * u * p0y + 2.0 * u * t * p1y + t * t * p2y;
            let len = 21.0 * sin(PI() * (t * 0.88 + 0.06));
            barbs += "M " + x + " " + y + " Q " + (x + side * len * 0.6) + " " + (y - len * 0.05) + " " + (x + side * len) + " " + (y + len * 0.42) + " ";
            barbs += "M " + x + " " + y + " Q " + (x - side * len * 0.1) + " " + (y - len * 0.6) + " " + (x - side * len * 0.42) + " " + (y - len * 0.92) + " ";
        }
        out.path(shaft, "", "#fff0cf", 9.0, 1.0);
        out.path(barbs, "", "#fff0cf", 5.4, 1.0);
        out.path(barbs, "", "#e8892f", 2.4, 1.0);
        out.path(shaft, "", "#4a1148", 3.6, 1.0);
    }
    out
}

fn render(ctx, props) {
    let w = ctx.width.to_float();
    let h = ctx.height.to_float();
    let k = w / 1080.0;
    let u = ctx.frame.to_float() / ctx.duration.to_float();
    let tau = 2.0 * PI();

    // Looping camera drift and push-in, both zero on the first frame.
    let cam_x = sin(tau * u);
    let cam_y = (cos(tau * u) - 1.0) * 0.5;
    let push = (1.0 - cos(tau * u)) * 0.5;

    let out = scene();
    let params = [cam_x, cam_y, u, push];
    let full = #{ x: 0.0, y: 0.0, w: w, h: h, time: ctx.time, params: params };
    let common = wgsl_common();
    out.shader(common + wgsl_sky(), full);
    out.shader(common + wgsl_arch(), full);
    out.shader(common + moth_tables() + wgsl_moth(), full);

    // The antennae follow the same bob and drift as the moth shader.
    let bob = sin(tau * u * 4.0 + 1.2) * 7.0 - sin(1.2) * 7.0;
    let wig = sin(tau * u * 3.0) * 8.0;
    let mx = (540.0 + cam_x * 22.0) * k;
    let my = (455.0 + cam_y * 8.0 + bob) * k;
    out.group(antennae(wig), mx, my, 0.94 * k * (1.0 + 0.025 * push), 0.0, 1.0);

    out.shader(common + wgsl_meadow(), full);

    // Seeds drifting up out of the meadow.
    let seeds = scene();
    for i in 0..34 {
        let life = u + random(i * 5 + 1);
        life -= floor(life);
        let x = 60.0 + 960.0 * random(i * 5 + 2) + 26.0 * sin(tau * life + 6.0 * random(i * 5 + 3)) + cam_x * 30.0;
        let y = 1010.0 + 190.0 * random(i * 5 + 4) - life * 400.0;
        let a = sin(PI() * life);
        if a > 0.04 {
            let s = 2.2 + 3.0 * random(i * 5 + 5);
            let seed = scene();
            seed.circle(0.0, 0.0, s * 3.0, "#ffd58a2c");
            seed.circle(0.0, 0.0, s * 1.6, "#ffe6b060");
            seed.circle(0.0, 0.0, s * 0.8, "#fffaea");
            seeds.group(seed, x, y, 1.0, 0.0, a);
        }
    }
    out.group(seeds, 0.0, 0.0, k, 0.0, 1.0);

    out.shader(common + wgsl_overlay(), full);
    out
}
