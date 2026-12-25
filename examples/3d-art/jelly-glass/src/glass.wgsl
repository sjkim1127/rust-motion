// Floating clear glass shapes with spectral dispersion on a dark backdrop.

struct Shape {
    pos_bound: vec4<f32>, // centre, bounding radius
    ax: vec4<f32>,        // local x axis, kind
    ay: vec4<f32>,        // local y axis, IOR offset
    az: vec4<f32>,        // local z axis, film amount
    dims: vec4<f32>,      // kind specific
    tint: vec4<f32>,      // absorption per unit length, dispersion scale
}

@group(0) @binding(2) var<storage, read> shapes: array<Shape>;

fn local(s: Shape, p: vec3<f32>) -> vec3<f32> {
    let d = p - s.pos_bound.xyz;
    return vec3<f32>(dot(d, s.ax.xyz), dot(d, s.ay.xyz), dot(d, s.az.xyz));
}

// Rounded box distance by Inigo Quilez (MIT).
// https://iquilezles.org/articles/distfunctions/
fn round_box(q: vec3<f32>, b: vec3<f32>, r: f32) -> f32 {
    let d = abs(q) - b + r;
    return length(max(d, vec3<f32>(0.0))) + min(max(d.x, max(d.y, d.z)), 0.0) - r;
}

fn shape_sd(i: u32, p: vec3<f32>) -> f32 {
    let s = shapes[i];
    let q = local(s, p);
    let m = s.dims;
    switch u32(s.ax.w) {
        case 0u: { // sphere: radius
            return length(q) - m.x;
        }
        case 1u: { // torus: major, minor (distance by Inigo Quilez, MIT)
            return length(vec2<f32>(length(q.xz) - m.x, q.y)) - m.y;
        }
        case 2u: { // rounded box: half extents, corner radius
            return round_box(q, m.xyz, m.w);
        }
        case 3u: { // faceted gem: a dodecahedron cut by an icosahedron
            let a = abs(q);
            let u = vec3<f32>(0.0, 0.525731, 0.850651);
            let v = vec3<f32>(0.0, 0.356822, 0.934172);
            let d12 = max(dot(a, u), max(dot(a, u.zxy), dot(a, u.yzx)));
            let d20 = max(dot(a, vec3<f32>(0.57735)),
                          max(dot(a, v), max(dot(a, v.zxy), dot(a, v.yzx))));
            return max(d12 - m.x, d20 - m.x * 0.985) - m.y;
        }
        case 4u: { // capsule: half length, radius (distance after Inigo Quilez, MIT)
            let h = clamp(q.y, -m.x, m.x);
            return length(q - vec3<f32>(0.0, h, 0.0)) - m.y;
        }
        case 5u: { // twisted bar: half width, half height, twist rate, corner
            let a = q.y * m.z;
            let c = cos(a);
            let sn = sin(a);
            let r = vec3<f32>(c * q.x - sn * q.z, q.y, sn * q.x + c * q.z);
            return round_box(r, vec3<f32>(m.x, m.y, m.x), m.w) * 0.55;
        }
        case 6u: { // coil: radius, tube, pitch, turns each side
            let turn = atan2(q.z, q.x) / TAU;
            let k = round(q.y / m.z - turn);
            let t = clamp(k + turn, -m.w, m.w);
            let a = t * TAU;
            let c = vec3<f32>(cos(a) * m.x, t * m.z, sin(a) * m.x);
            return (length(q - c) - m.y) * 0.8;
        }
        case 7u: { // (2,3) torus knot: major, offset, tube
            let a = atan2(q.z, q.x);
            var c = vec2<f32>(length(q.xz) - m.x, q.y);
            let t = a * 1.5;
            let cs = cos(t);
            let sn = sin(t);
            c = vec2<f32>(cs * c.x + sn * c.y, -sn * c.x + cs * c.y);
            c.x = abs(c.x) - m.y;
            return (length(c) - m.z) * 0.62;
        }
        case 8u: { // wavy ring: major, minor, waves, amplitude
            let a = atan2(q.z, q.x);
            let y = q.y - m.w * sin(a * m.z);
            return (length(vec2<f32>(length(q.xz) - m.x, y)) - m.y) * 0.65;
        }
        default: { // fluted orb: radius, depth, flutes, twist
            let a = atan2(q.z, q.x) + q.y * m.w;
            let r = length(q);
            let side = length(q.xz) / max(r, 1e-4);
            return (r - m.x - m.y * side * side * sin(a * m.z)) * 0.5;
        }
    }
}

struct Surf {
    d: f32,
    i: u32,
}

fn map(p: vec3<f32>) -> Surf {
    var best = Surf(1e5, 0u);
    for (var i = 0u; i < params.tile.w; i++) {
        let s = shapes[i];
        let bd = length(p - s.pos_bound.xyz) - s.pos_bound.w;
        if (bd >= best.d) { continue; }
        var d = bd;
        if (bd < 0.08) { d = shape_sd(i, p); }
        if (d < best.d) { best = Surf(d, i); }
    }
    return best;
}

// Tetrahedron normal from Inigo Quilez (MIT), who credits Paulo Falcao.
// https://iquilezles.org/articles/normalsSDF/
fn normal_of(i: u32, p: vec3<f32>) -> vec3<f32> {
    let k = vec2<f32>(1.0, -1.0);
    let e = 0.0006;
    return normalize(
        k.xyy * shape_sd(i, p + k.xyy * e) + k.yyx * shape_sd(i, p + k.yyx * e)
        + k.yxy * shape_sd(i, p + k.yxy * e) + k.xxx * shape_sd(i, p + k.xxx * e));
}

struct Hit {
    t: f32,
    i: u32,
    found: bool,
}

fn scene_hit(ro: vec3<f32>, rd: vec3<f32>) -> Hit {
    // March only the span where the ray crosses some bounding sphere.
    var near = 1e9;
    var far = 0.0;
    for (var i = 0u; i < params.tile.w; i++) {
        let s = shapes[i];
        let oc = ro - s.pos_bound.xyz;
        let b = dot(oc, rd);
        let h = b * b - dot(oc, oc) + s.pos_bound.w * s.pos_bound.w;
        if (h > 0.0) {
            let sq = sqrt(h);
            if (-b + sq > 0.0) {
                near = min(near, max(-b - sq, 0.0));
                far = max(far, -b + sq);
            }
        }
    }
    var t = near;
    if (far > near) {
        for (var k = 0; k < 200; k++) {
            let s = map(ro + rd * t);
            if (s.d < 0.0005) {
                return Hit(t, s.i, true);
            }
            t += s.d;
            if (t > far) { break; }
        }
    }
    return Hit(0.0, 0u, false);
}

fn shape_exit(i: u32, ro: vec3<f32>, rd: vec3<f32>) -> f32 {
    var t = 0.003;
    for (var k = 0; k < 180; k++) {
        let d = -shape_sd(i, ro + rd * t);
        if (d < 0.0004) { break; }
        t += max(d, 0.002);
    }
    return t;
}

// Studio rig of strip lights seen only in reflections and refractions.
fn env(d: vec3<f32>) -> vec3<f32> {
    var c = vec3<f32>(0.0055, 0.0052, 0.010) + vec3<f32>(0.010, 0.008, 0.022) * (0.5 - 0.5 * d.y);
    c += vec3<f32>(1.0, 0.98, 0.95) * 11.0
        * softbox(d, normalize(vec3<f32>(-0.92, 0.12, 0.30)), vec2<f32>(0.035, 1.10), 0.012);
    c += vec3<f32>(0.80, 0.92, 1.0) * 9.0
        * softbox(d, normalize(vec3<f32>(0.80, 0.18, -0.56)), vec2<f32>(0.028, 1.20), 0.010);
    c += vec3<f32>(0.92, 0.94, 1.0) * 2.4
        * softbox(d, normalize(vec3<f32>(0.05, 1.0, 0.25)), vec2<f32>(0.62, 0.22), 0.10);
    c += vec3<f32>(1.0, 0.58, 0.18) * 3.2
        * softbox(d, normalize(vec3<f32>(0.30, -0.90, 0.20)), vec2<f32>(0.55, 0.07), 0.04);
    c += vec3<f32>(1.0, 0.16, 0.66) * 4.5
        * softbox(d, normalize(vec3<f32>(-0.50, -0.12, -0.85)), vec2<f32>(0.045, 0.75), 0.02);
    c += vec3<f32>(0.10, 0.72, 1.0) * 4.5
        * softbox(d, normalize(vec3<f32>(0.42, 0.30, -0.85)), vec2<f32>(0.62, 0.035), 0.015);
    c += vec3<f32>(1.0, 1.0, 1.0) * 7.0
        * softbox(d, normalize(vec3<f32>(-0.05, -0.38, -0.92)), vec2<f32>(0.75, 0.018), 0.008);
    c += vec3<f32>(1.0, 1.0, 1.0) * 6.0
        * softbox(d, normalize(vec3<f32>(-0.28, 0.45, -0.85)), vec2<f32>(0.016, 0.40), 0.006);
    c += vec3<f32>(0.95, 0.96, 1.0) * 4.0
        * softbox(d, normalize(vec3<f32>(0.55, 0.50, 0.66)), vec2<f32>(0.10, 0.16), 0.03);
    c += vec3<f32>(0.55, 0.45, 1.0) * 0.8
        * softbox(d, normalize(vec3<f32>(-0.6, -0.5, 0.62)), vec2<f32>(0.30, 0.10), 0.08);
    c += vec3<f32>(0.05, 0.16, 0.42)
        * softbox(d, normalize(vec3<f32>(0.85, -0.25, -0.45)), vec2<f32>(0.55, 0.75), 0.45);
    c += vec3<f32>(0.34, 0.05, 0.36)
        * softbox(d, normalize(vec3<f32>(-0.80, 0.45, -0.40)), vec2<f32>(0.55, 0.60), 0.45);
    c += vec3<f32>(0.02, 0.24, 0.22)
        * softbox(d, normalize(vec3<f32>(-0.55, -0.70, -0.45)), vec2<f32>(0.40, 0.40), 0.35);
    return c;
}

fn backdrop(rd: vec3<f32>) -> vec3<f32> {
    let v = rd.xy / max(-rd.z, 0.1);
    let spot = exp(-dot(v - vec2<f32>(0.0, 0.05), v - vec2<f32>(0.0, 0.05)) * 22.0);
    return vec3<f32>(0.0058, 0.0054, 0.0095) + vec3<f32>(0.0060, 0.0045, 0.0160) * spot;
}

fn trace(ray: Ray, spectral: f32, first_choice: f32) -> Sample {
    var ro = ray.o;
    var rd = ray.d;
    var tp = vec3<f32>(1.0);
    var sum = vec3<f32>(0.0);
    var inside = false;
    var current = 0u;
    var dispersed = false;
    var touched = false;
    var first_id = 0.0;
    var stratified = true;
    let lambda = 385.0 + 320.0 * spectral;
    let um = lambda * 0.001;
    // Cauchy dispersion, centred on 550 nm.
    let spread = 1.0 / (um * um) - 1.0 / (0.55 * 0.55);
    for (var bounce = 0; bounce < 14; bounce++) {
        var p: vec3<f32>;
        var n: vec3<f32>;
        if (inside) {
            let t = shape_exit(current, ro, rd);
            p = ro + rd * t;
            n = -normal_of(current, p);
            tp *= exp(-shapes[current].tint.xyz * t);
        } else {
            let hit = scene_hit(ro, rd);
            if (!hit.found) {
                if (touched) {
                    sum += tp * env(rd);
                } else {
                    sum += tp * backdrop(rd);
                }
                break;
            }
            current = hit.i;
            p = ro + rd * hit.t;
            n = normal_of(current, p);
            if (bounce == 0) { first_id = f32(current) + 1.0; }
        }
        touched = true;
        let shape = shapes[current];
        let ior = 1.50 + shape.ay.w + 0.040 * shape.tint.w * spread;
        let eta = select(1.0 / ior, ior, inside);
        let cos_i = clamp(-dot(rd, n), 0.0, 1.0);
        var f = fresnel(cos_i, eta);
        var reflect_tint = vec3<f32>(1.0);
        if (!inside && shape.az.w > 0.0) {
            // Optional holographic coating.
            let q = local(shape, p);
            let film = thin_film(cos_i, 300.0 + 420.0 * vnoise(q * 2.2));
            reflect_tint = mix(vec3<f32>(1.0), film * 2.6, shape.az.w);
            f = clamp(f + 0.10 * shape.az.w, 0.0, 1.0);
        }
        var pick = f;
        if (f < 1.0) { pick = clamp(f, 0.16, 0.92); }
        let coin = select(rand(), first_choice, stratified);
        stratified = false;
        if (coin < pick) {
            tp *= reflect_tint * (f / pick);
            rd = reflect(rd, n);
            ro = p + n * 0.0025;
        } else {
            tp *= (1.0 - f) / (1.0 - pick);
            if (!dispersed && shape.tint.w > 0.0) {
                tp *= wavelength_rgb(lambda);
                dispersed = true;
            }
            rd = normalize(refract(rd, n, eta));
            ro = p - n * 0.0025;
            inside = !inside;
        }
        if (max(abs(tp.x), max(abs(tp.y), abs(tp.z))) < 0.004) { break; }
    }
    return Sample(sum, first_id);
}
