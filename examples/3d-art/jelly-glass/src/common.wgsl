// Shared code for the path tracers: parameters, RNG, noise, camera, optics
// helpers and the accumulation entry point. Formulas taken from published
// sources are marked where they appear; see THIRD_PARTY_NOTICES.md.

struct Params {
    size: vec4<u32>,       // width, height, first sample, samples in this pass
    tile: vec4<u32>,       // first row, end row, seed, shape count
    cam_pos: vec4<f32>,    // xyz, aperture radius
    cam_target: vec4<f32>, // xyz, focus distance
    cam_lens: vec4<f32>,   // tan(half vertical fov), unused
    spec_norm: vec4<f32>,  // spectral white balance
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read_write> accum: array<vec4<f32>>;

const PI: f32 = 3.14159265;
const TAU: f32 = 6.28318531;

var<private> rng_state: u32;

// 32-bit hash from M. E. O'Neill's PCG library, pcg-c (MIT): one step of its LCG
// followed by its RXS-M-XS output permutation. https://github.com/imneme/pcg-c
fn pcg_hash(v: u32) -> u32 {
    let s = v * 747796405u + 2891336453u;
    let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}

fn rand() -> f32 {
    rng_state = pcg_hash(rng_state);
    return f32(rng_state >> 8u) * (1.0 / 16777216.0);
}

fn hash_cell(c: vec3<i32>) -> u32 {
    let u = vec3<u32>(c + vec3<i32>(4096, 4096, 4096));
    return pcg_hash(u.x + pcg_hash(u.y + pcg_hash(u.z)));
}

fn unit_float(h: u32) -> f32 {
    return f32(h >> 8u) * (1.0 / 16777216.0);
}

fn vnoise(p: vec3<f32>) -> f32 {
    let i = vec3<i32>(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let n000 = unit_float(hash_cell(i));
    let n100 = unit_float(hash_cell(i + vec3<i32>(1, 0, 0)));
    let n010 = unit_float(hash_cell(i + vec3<i32>(0, 1, 0)));
    let n110 = unit_float(hash_cell(i + vec3<i32>(1, 1, 0)));
    let n001 = unit_float(hash_cell(i + vec3<i32>(0, 0, 1)));
    let n101 = unit_float(hash_cell(i + vec3<i32>(1, 0, 1)));
    let n011 = unit_float(hash_cell(i + vec3<i32>(0, 1, 1)));
    let n111 = unit_float(hash_cell(i + vec3<i32>(1, 1, 1)));
    return mix(
        mix(mix(n000, n100, u.x), mix(n010, n110, u.x), u.y),
        mix(mix(n001, n101, u.x), mix(n011, n111, u.x), u.y),
        u.z);
}

// Quadratic smooth minimum by Inigo Quilez (MIT).
// https://iquilezles.org/articles/smin/
fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}

fn smax(a: f32, b: f32, k: f32) -> f32 {
    return -smin(-a, -b, k);
}

// Unpolarized Fresnel reflectance; eta = n_incident / n_transmitted.
fn fresnel(cos_i: f32, eta: f32) -> f32 {
    let c = clamp(cos_i, 0.0, 1.0);
    let sin2_t = eta * eta * (1.0 - c * c);
    if (sin2_t >= 1.0) {
        return 1.0;
    }
    let ct = sqrt(1.0 - sin2_t);
    let rs = (eta * c - ct) / (eta * c + ct);
    let rp = (c - eta * ct) / (c + eta * ct);
    return 0.5 * (rs * rs + rp * rp);
}

// Interference colour of a thin film of the given optical thickness (nm).
fn thin_film(cos_i: f32, thickness: f32) -> vec3<f32> {
    let n = 1.4;
    let sin2_t = (1.0 - cos_i * cos_i) / (n * n);
    let ct = sqrt(max(1.0 - sin2_t, 0.0));
    let phase = 4.0 * PI * n * thickness * ct / vec3<f32>(650.0, 540.0, 450.0);
    return 0.5 - 0.5 * cos(phase);
}

// Rectangular area light on the environment sphere.
fn softbox(d: vec3<f32>, c: vec3<f32>, half: vec2<f32>, soft: f32) -> f32 {
    let z = dot(d, c);
    if (z <= 0.05) {
        return 0.0;
    }
    var up = vec3<f32>(0.0, 1.0, 0.0);
    if (abs(c.y) > 0.95) {
        up = vec3<f32>(0.0, 0.0, 1.0);
    }
    let t = normalize(cross(up, c));
    let b = cross(c, t);
    let u = abs(dot(d, t)) / z;
    let v = abs(dot(d, b)) / z;
    return (1.0 - smoothstep(half.x - soft, half.x + soft, u))
         * (1.0 - smoothstep(half.y - soft, half.y + soft, v));
}

// Multi-lobe piecewise-Gaussian fit of the CIE 1931 colour matching functions
// from Wyman, Sloan and Shirley, "Simple Analytic Approximations to the CIE XYZ
// Color Matching Functions", JCGT 2(2), 2013, written with standard deviations
// and converted to linear sRGB.
fn lobe(x: f32, mu: f32, s1: f32, s2: f32) -> f32 {
    let s = select(s2, s1, x < mu);
    let t = (x - mu) / s;
    return exp(-0.5 * t * t);
}

fn wavelength_rgb(l: f32) -> vec3<f32> {
    let x = 1.056 * lobe(l, 599.8, 37.9, 31.0) + 0.362 * lobe(l, 442.0, 16.0, 26.7)
          - 0.065 * lobe(l, 501.1, 20.4, 26.2);
    let y = 0.821 * lobe(l, 568.8, 46.9, 40.5) + 0.286 * lobe(l, 530.9, 16.3, 31.1);
    let z = 1.217 * lobe(l, 437.0, 11.8, 36.0) + 0.681 * lobe(l, 459.0, 26.0, 13.8);
    let rgb = vec3<f32>(
        3.2406 * x - 1.5372 * y - 0.4986 * z,
        -0.9689 * x + 1.8758 * y + 0.0415 * z,
        0.0557 * x - 0.2040 * y + 1.0570 * z);
    return rgb * params.spec_norm.xyz;
}

struct Ray {
    o: vec3<f32>,
    d: vec3<f32>,
}

fn camera_ray(px: vec2<f32>, lens: vec2<f32>) -> Ray {
    let fwd = normalize(params.cam_target.xyz - params.cam_pos.xyz);
    let right = normalize(cross(fwd, vec3<f32>(0.0, 1.0, 0.0)));
    let up = cross(right, fwd);
    let res = vec2<f32>(f32(params.size.x), f32(params.size.y));
    let ndc = px / res * 2.0 - 1.0;
    let th = params.cam_lens.x;
    let dir = normalize(fwd + right * ndc.x * th * res.x / res.y - up * ndc.y * th);
    let focus_point = params.cam_pos.xyz + dir * (params.cam_target.w / dot(dir, fwd));
    let r = sqrt(lens.x) * params.cam_pos.w;
    let a = lens.y * TAU;
    let o = params.cam_pos.xyz + right * (cos(a) * r) + up * (sin(a) * r);
    return Ray(o, normalize(focus_point - o));
}

struct Sample {
    radiance: vec3<f32>,
    object_id: f32,
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let px = gid.x;
    let py = gid.y + params.tile.x;
    if (px >= params.size.x || py >= params.tile.y) {
        return;
    }
    let index = py * params.size.x + px;
    let base = pcg_hash(px + pcg_hash(py + pcg_hash(params.tile.z)));
    let rot = vec4<f32>(
        unit_float(pcg_hash(base + 1u)),
        unit_float(pcg_hash(base + 2u)),
        unit_float(pcg_hash(base + 3u)),
        unit_float(pcg_hash(base + 4u)));
    var sum = vec3<f32>(0.0);
    var object_id = accum[index].w;
    for (var s = 0u; s < params.size.w; s++) {
        let n = params.size.z + s;
        rng_state = pcg_hash(base + pcg_hash(n));
        // Low-discrepancy (R4) pixel position, wavelength and first-surface choice.
        // Additive recurrence from Martin Roberts, "The Unreasonable Effectiveness
        // of Quasirandom Sequences".
        let k = f32(n % 65536u);
        let ld = fract(rot + k * vec4<f32>(0.8566748838, 0.7338918566, 0.6287067210, 0.5385972572));
        let lens = vec2<f32>(rand(), rand());
        let ray = camera_ray(vec2<f32>(f32(px), f32(py)) + ld.xy, lens);
        let result = trace(ray, ld.z, ld.w);
        sum += clamp(result.radiance, vec3<f32>(-20.0), vec3<f32>(60.0));
        if (n == 0u) {
            object_id = result.object_id;
        }
    }
    accum[index] = vec4<f32>(accum[index].xyz + sum, object_id);
}
