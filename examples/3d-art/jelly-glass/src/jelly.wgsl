// Iridescent jelly dome with a glossy cherry on a black mirror floor.

const JELLY_H: f32 = 1.50;
const LOBES: f32 = 14.0;
const TWIST: f32 = 0.62;
const IOR_JELLY: f32 = 1.36;
const FLOOR_Y: f32 = -0.06;
const CHERRY_C: vec3<f32> = vec3<f32>(0.03, 1.79, 0.02);

const ID_JELLY: i32 = 1;
const ID_CHERRY: i32 = 2;
const ID_STEM: i32 = 3;
const ID_PEARL: i32 = 4;
const ID_RIM: i32 = 5;
const ID_FLOOR: i32 = 6;

fn jelly_sd(p: vec3<f32>) -> f32 {
    let rad = length(p.xz);
    let a = atan2(p.z, p.x) + TWIST * p.y;
    let h = clamp(p.y / JELLY_H, 0.0, 1.0);
    // Mould flutes: rounded ridges with soft creases between them.
    let s = sin(a * LOBES * 0.5);
    let ridge = sqrt(s * s + 0.035);
    let amp = mix(0.15, 0.06, smoothstep(0.15, 0.95, h));
    let r = rad / (1.0 + amp * (ridge - 0.66));
    let ex = r / 1.20;
    let ey = max(p.y - 0.10, 0.0) / 1.62;
    let e = pow(pow(ex, 2.4) + pow(ey, 2.4) + 1e-6, 1.0 / 2.4);
    var d = (e - 1.0) * 1.1;
    d = smax(d, p.y - JELLY_H, 0.20);
    d = smax(d, -p.y, 0.05);
    // Scalloped foot.
    let lip = length(vec2<f32>(r - 1.20, p.y - 0.10)) - 0.105;
    d = smin(d, lip, 0.10);
    // Dimple that seats the cherry.
    let dimple = length(p - vec3<f32>(0.0, JELLY_H + 0.27, 0.0)) - 0.34;
    d = smax(d, -dimple, 0.09);
    return d * 0.72;
}

fn cherry_sd(p: vec3<f32>) -> f32 {
    var q = p - CHERRY_C;
    let c = cos(-0.22);
    let s = sin(-0.22);
    q = vec3<f32>(c * q.x - s * q.y, s * q.x + c * q.y, q.z);
    var d = length(q * vec3<f32>(1.0, 1.05, 1.0)) - 0.366;
    d = smax(d, -(length(q - vec3<f32>(0.0, 0.42, 0.0)) - 0.14), 0.10);
    d -= 0.012 * smoothstep(0.05, 0.30, abs(q.x)) * smoothstep(0.0, 0.3, q.y);
    return d * 0.9;
}

// Capsule distance by Inigo Quilez (MIT).
// https://iquilezles.org/articles/distfunctions/
fn capsule_sd(p: vec3<f32>, a: vec3<f32>, b: vec3<f32>, r: f32) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
    return length(pa - ba * h) - r;
}

fn stem_sd(p: vec3<f32>) -> f32 {
    let a = CHERRY_C + vec3<f32>(0.04, 0.25, 0.0);
    let b = CHERRY_C + vec3<f32>(0.02, 0.80, 0.05);
    let c = CHERRY_C + vec3<f32>(0.56, 0.93, -0.05);
    // Bounding sphere first: the curve is only evaluated nearby.
    let bound = length(p - (a + 2.0 * b + c) * 0.25) - 0.62;
    if (bound > 0.05) {
        return bound;
    }
    var prev = a;
    var d = 1e5;
    for (var i = 1; i <= 10; i++) {
        let t = f32(i) / 10.0;
        let q = mix(mix(a, b, t), mix(b, c, t), t);
        d = min(d, capsule_sd(p, prev, q, 0.020 + 0.010 * t * t));
        prev = q;
    }
    d = smin(d, length(p - c) - 0.040, 0.02);
    return d;
}

fn pearl_center(i: i32) -> vec3<f32> {
    let a = f32(i) * TAU / 9.0 + 0.35;
    let lift = select(0.0, 0.012, (i % 2) == 0);
    return vec3<f32>(cos(a) * 0.485, JELLY_H + 0.035 + lift, sin(a) * 0.485);
}

fn pearl_radius(i: i32) -> f32 {
    return select(0.050, 0.072, (i % 2) == 0);
}

fn pearls_sd(p: vec3<f32>) -> f32 {
    let bound = length(vec2<f32>(length(p.xz) - 0.485, p.y - JELLY_H - 0.04)) - 0.10;
    if (bound > 0.03) {
        return bound;
    }
    var d = 1e5;
    for (var i = 0; i < 9; i++) {
        d = min(d, length(p - pearl_center(i)) - pearl_radius(i));
    }
    return d;
}

// Torus distance by Inigo Quilez (MIT), also used for the foot and the pearl
// bound above. https://iquilezles.org/articles/distfunctions/
fn rim_sd(p: vec3<f32>) -> f32 {
    return length(vec2<f32>(length(p.xz) - 1.56, p.y - (FLOOR_Y + 0.028))) - 0.028;
}

struct Surf {
    d: f32,
    id: i32,
}

fn map(p: vec3<f32>) -> Surf {
    var r = Surf(jelly_sd(p), ID_JELLY);
    let c = cherry_sd(p);
    if (c < r.d) { r = Surf(c, ID_CHERRY); }
    let st = stem_sd(p);
    if (st < r.d) { r = Surf(st, ID_STEM); }
    let pe = pearls_sd(p);
    if (pe < r.d) { r = Surf(pe, ID_PEARL); }
    let rm = rim_sd(p);
    if (rm < r.d) { r = Surf(rm, ID_RIM); }
    return r;
}

fn object_sd(id: i32, p: vec3<f32>) -> f32 {
    switch id {
        case 1: { return jelly_sd(p); }
        case 2: { return cherry_sd(p); }
        case 3: { return stem_sd(p); }
        case 4: { return pearls_sd(p); }
        default: { return rim_sd(p); }
    }
}

// Tetrahedron normal from Inigo Quilez (MIT), who credits Paulo Falcao.
// https://iquilezles.org/articles/normalsSDF/
fn normal_of(id: i32, p: vec3<f32>) -> vec3<f32> {
    let k = vec2<f32>(1.0, -1.0);
    let e = 0.0007;
    return normalize(
        k.xyy * object_sd(id, p + k.xyy * e) + k.yyx * object_sd(id, p + k.yyx * e)
        + k.yxy * object_sd(id, p + k.yxy * e) + k.xxx * object_sd(id, p + k.xxx * e));
}

struct Hit {
    t: f32,
    id: i32,
}

fn scene_hit(ro: vec3<f32>, rd: vec3<f32>) -> Hit {
    var hit = Hit(1e9, 0);
    var t_floor = 1e9;
    if (rd.y < -1e-4) {
        let t = (FLOOR_Y - ro.y) / rd.y;
        if (t > 0.0) { t_floor = t; }
    }
    // Ray against the bounding box of every raised object.
    let inv = 1.0 / rd;
    let t0 = (vec3<f32>(-1.68, FLOOR_Y - 0.01, -1.68) - ro) * inv;
    let t1 = (vec3<f32>(1.68, 2.85, 1.68) - ro) * inv;
    let lo = min(t0, t1);
    let hi = max(t0, t1);
    let near = max(max(max(lo.x, lo.y), lo.z), 0.0);
    let far = min(min(hi.x, hi.y), min(hi.z, t_floor));
    if (near < far) {
        var t = near + 0.0015;
        for (var i = 0; i < 220; i++) {
            let s = map(ro + rd * t);
            if (s.d < 0.0006) {
                hit.t = t;
                hit.id = s.id;
                return hit;
            }
            t += s.d;
            if (t > far) { break; }
        }
    }
    if (t_floor < 1e8) {
        hit.t = t_floor;
        hit.id = ID_FLOOR;
    }
    return hit;
}

fn jelly_exit(ro: vec3<f32>, rd: vec3<f32>) -> f32 {
    var t = 0.004;
    for (var i = 0; i < 160; i++) {
        let d = -jelly_sd(ro + rd * t);
        if (d < 0.0005) { break; }
        t += max(d, 0.003);
    }
    return t;
}

// Iridescent body colour: aqua at the foot, ultraviolet waist, rose crown.
fn jelly_tint(p: vec3<f32>, wobble: f32) -> vec3<f32> {
    let h = clamp(p.y / JELLY_H + wobble, 0.0, 1.0);
    let aqua = vec3<f32>(0.02, 0.85, 0.80);
    let blue = vec3<f32>(0.10, 0.30, 1.00);
    let violet = vec3<f32>(0.55, 0.12, 1.00);
    let rose = vec3<f32>(1.00, 0.16, 0.50);
    let peach = vec3<f32>(1.00, 0.50, 0.28);
    var c = mix(aqua, blue, smoothstep(0.08, 0.36, h));
    c = mix(c, violet, smoothstep(0.34, 0.56, h));
    c = mix(c, rose, smoothstep(0.56, 0.80, h));
    return mix(c, peach, smoothstep(0.86, 1.0, h));
}

struct Medium {
    radiance: vec3<f32>,
    transmittance: vec3<f32>,
}

// Glow, light veils and glitter gathered along one straight path inside the jelly.
fn jelly_medium(ro: vec3<f32>, rd: vec3<f32>, len: f32) -> Medium {
    let n = clamp(u32(len / 0.055) + 1u, 2u, 48u);
    let dt = len / f32(n);
    let jitter = rand();
    var trans = vec3<f32>(1.0);
    var light = vec3<f32>(0.0);
    var last_cell = vec3<i32>(1000000);
    let cell_size = 0.085;
    for (var i = 0u; i < n; i++) {
        let t = (f32(i) + jitter) * dt;
        let p = ro + rd * t;
        let a = atan2(p.z, p.x) + TWIST * p.y;
        let rad = length(p.xz);
        let around = vec2<f32>(cos(a), sin(a));
        let coarse = vnoise(vec3<f32>(around * (rad * 3.0 + 1.0), p.y * 2.2));
        let fine = vnoise(vec3<f32>(around * 11.0, p.y * 3.0 + rad * 2.0));
        let tint = jelly_tint(p, (coarse - 0.5) * 0.42);
        // Vertical veils that follow the flutes, brighter towards the foot.
        let veil = pow(max(fine * 0.75 + coarse * 0.45 - 0.55, 0.0) * 2.1, 3.0);
        let core = exp(-3.2 * (rad * rad * 0.9 + (p.y - 0.25) * (p.y - 0.25) * 1.3));
        let base_pool = exp(-7.0 * max(p.y, 0.0));
        light += trans * dt * (tint * (0.065 + 1.45 * veil + 0.75 * core + 0.40 * base_pool)
                              + vec3<f32>(0.35, 0.45, 0.5) * veil * veil * 0.45);
        // Glitter flakes on a jittered grid.
        let cell = vec3<i32>(floor(p / cell_size));
        if (any(cell != last_cell)) {
            last_cell = cell;
            var h = hash_cell(cell);
            if (unit_float(h) < 0.085) {
                h = pcg_hash(h);
                let ox = unit_float(h);
                h = pcg_hash(h);
                let oy = unit_float(h);
                h = pcg_hash(h);
                let oz = unit_float(h);
                let c = (vec3<f32>(cell) + 0.15 + 0.7 * vec3<f32>(ox, oy, oz)) * cell_size;
                let along = dot(c - ro, rd);
                if (along > 0.0 && along < len) {
                    let miss = length(c - ro - rd * along);
                    let r = 0.0075;
                    if (miss < r) {
                        h = pcg_hash(h);
                        let power = pow(unit_float(h), 5.0) * 22.0 + 0.5;
                        h = pcg_hash(h);
                        // I. Quilez's cosine palette a + b*cos(2*pi*(t + d)) (MIT License).
                        let hue = 0.5 + 0.5 * cos(TAU * (unit_float(h) + vec3<f32>(0.0, 0.33, 0.67)));
                        light += trans * mix(vec3<f32>(1.0), hue, 0.65) * power * (1.0 - miss / r);
                    }
                }
            }
        }
        let sigma = (vec3<f32>(1.0) - tint) * 0.90 + 0.05;
        trans *= exp(-sigma * dt);
    }
    return Medium(light, trans);
}

fn env(d: vec3<f32>) -> vec3<f32> {
    var c = vec3<f32>(0.0025, 0.0018, 0.005);
    c += vec3<f32>(1.0, 0.95, 0.92) * 7.0
        * softbox(d, normalize(vec3<f32>(-0.62, 0.55, 0.56)), vec2<f32>(0.16, 0.34), 0.05);
    c += vec3<f32>(0.85, 0.90, 1.0) * 2.2
        * softbox(d, normalize(vec3<f32>(0.1, 1.0, 0.1)), vec2<f32>(0.55, 0.40), 0.25);
    c += vec3<f32>(0.20, 0.85, 1.0) * 6.0
        * softbox(d, normalize(vec3<f32>(0.93, 0.22, -0.28)), vec2<f32>(0.07, 0.95), 0.03);
    c += vec3<f32>(1.0, 0.18, 0.70) * 5.0
        * softbox(d, normalize(vec3<f32>(-0.92, 0.18, -0.36)), vec2<f32>(0.11, 0.95), 0.04);
    c += vec3<f32>(1.0, 0.55, 0.35) * 2.2
        * softbox(d, normalize(vec3<f32>(0.2, 0.42, -0.88)), vec2<f32>(0.75, 0.22), 0.25);
    c += vec3<f32>(0.9, 0.95, 1.0) * 3.0
        * softbox(d, normalize(vec3<f32>(0.66, 0.30, 0.68)), vec2<f32>(0.055, 0.50), 0.03);
    c += vec3<f32>(0.6, 0.7, 1.0) * 0.35
        * softbox(d, normalize(vec3<f32>(0.0, 0.15, 1.0)), vec2<f32>(1.0, 0.6), 0.5);
    return c;
}

// Haze lit by the jelly: found analytically from how closely the view ray
// passes an ellipsoid around it, so it has no hard edges.
fn air_glow(ro: vec3<f32>, rd: vec3<f32>) -> vec3<f32> {
    let centre = vec3<f32>(0.0, 0.70, 0.0);
    let scale = vec3<f32>(1.0 / 1.32, 1.0 / 1.02, 1.0 / 1.32);
    let o = (ro - centre) * scale;
    let d = normalize(rd * scale);
    let t = max(-dot(o, d), 0.0);
    let q = o + d * t;
    let miss = max(length(q) - 1.0, 0.0);
    let height = min(q.y / scale.y + centre.y, JELLY_H * 0.70);
    let tint = jelly_tint(vec3<f32>(0.0, height, 0.0), 0.04);
    let halo = tint * (0.034 * exp(-miss * 9.0) + 0.009 * exp(-miss * 2.8));
    let wide = vec3<f32>(0.0075, 0.0030, 0.020) * exp(-dot(q, q) * 0.38);
    return halo + wide;
}

fn cosine_dir(n: vec3<f32>) -> vec3<f32> {
    let u = rand() * 2.0 - 1.0;
    let a = rand() * TAU;
    let s = sqrt(max(1.0 - u * u, 0.0));
    return normalize(n + vec3<f32>(s * cos(a), s * sin(a), u) * 0.999);
}

fn rough_reflect(rd: vec3<f32>, n: vec3<f32>, rough: f32) -> vec3<f32> {
    let r = reflect(rd, n);
    let out = normalize(r + (cosine_dir(r) - r) * rough);
    if (dot(out, n) <= 0.0) { return r; }
    return out;
}

fn trace(ray: Ray, spectral: f32, first_choice: f32) -> Sample {
    var ro = ray.o;
    var rd = ray.d;
    var tp = vec3<f32>(1.0);
    var sum = vec3<f32>(0.0);
    var inside = false;
    var first_id = 0.0;
    var via_floor = false;
    var stratified = true;
    for (var bounce = 0; bounce < 9; bounce++) {
        if (inside) {
            let len = jelly_exit(ro, rd);
            let m = jelly_medium(ro, rd, len);
            sum += tp * m.radiance;
            tp *= m.transmittance;
            let p = ro + rd * len;
            let n = normal_of(ID_JELLY, p);
            let cos_i = clamp(dot(rd, n), 0.0, 1.0);
            let f = fresnel(cos_i, IOR_JELLY);
            if (rand() < f) {
                rd = reflect(rd, -n);
                ro = p - n * 0.004;
            } else {
                rd = normalize(refract(rd, -n, IOR_JELLY));
                ro = p + n * 0.004;
                inside = false;
            }
            continue;
        }
        let hit = scene_hit(ro, rd);
        if (bounce == 0) {
            first_id = f32(hit.id);
            // Soft glow in the air around the jelly.
            var veil = 1.0;
            if (hit.id == ID_JELLY) { veil = 0.25; }
            if (hit.id == ID_CHERRY || hit.id == ID_STEM || hit.id == ID_PEARL) { veil = 0.0; }
            sum += air_glow(ro, rd) * veil;
        }
        if (hit.id == 0) {
            if (bounce == 0) {
                break;
            } else if (via_floor) {
                sum += tp * env(rd) * 0.012;
            } else {
                sum += tp * env(rd);
            }
            break;
        }
        let p = ro + rd * hit.t;
        if (hit.id == ID_FLOOR) {
            let r = length(p.xz);
            let cos_i = clamp(-rd.y, 0.0, 1.0);
            // Light spilling from the jelly onto the glossy floor.
            let pool = exp(-5.5 * max(r - 1.16, 0.0)) * smoothstep(1.02, 1.25, r);
            sum += tp * vec3<f32>(0.004, 0.050, 0.060) * pool;
            let f = fresnel(cos_i, 1.0 / 1.5);
            let fade = exp(-max(r - 1.4, 0.0) * 0.85);
            tp *= min(f * 3.2, 0.55) * fade;
            rd = rough_reflect(rd, vec3<f32>(0.0, 1.0, 0.0), 0.018);
            ro = p + vec3<f32>(0.0, 0.002, 0.0);
            via_floor = true;
            continue;
        }
        let n = normal_of(hit.id, p);
        let cos_i = clamp(-dot(rd, n), 0.0, 1.0);
        if (hit.id == ID_JELLY) {
            let wob = vnoise(p * 2.3);
            let film = thin_film(cos_i, 260.0 + 340.0 * wob + 140.0 * p.y);
            let f = fresnel(cos_i, 1.0 / IOR_JELLY);
            let tint = mix(vec3<f32>(1.0), film * 2.4, 0.72);
            // Pearly sheen on grazing flanks.
            sum += tp * film * pow(1.0 - cos_i, 2.6) * 0.20;
            let pick = clamp(f, 0.20, 0.9);
            let coin = select(rand(), first_choice, stratified);
            stratified = false;
            if (coin < pick) {
                tp *= tint * (f * 1.5 / pick);
                rd = rough_reflect(rd, n, 0.006);
                ro = p + n * 0.003;
            } else {
                tp *= (1.0 - f) / (1.0 - pick);
                rd = normalize(refract(rd, n, 1.0 / IOR_JELLY));
                ro = p - n * 0.004;
                inside = true;
            }
            continue;
        }
        let f = fresnel(cos_i, 1.0 / 1.52);
        if (hit.id == ID_CHERRY) {
            let q = p - CHERRY_C;
            let mottled = vnoise(q * 14.0);
            // Candy glaze: a red glow from within plus a sharp clear coat.
            let key = dot(n, normalize(vec3<f32>(-0.62, 0.55, 0.56)));
            let wrap = clamp((key + 0.45) / 1.45, 0.0, 1.0);
            let bounce_light = clamp(dot(n, normalize(vec3<f32>(0.55, -0.55, 0.62))), 0.0, 1.0);
            let inner = vec3<f32>(0.36, 0.0, 0.008) * (0.03 + 1.05 * wrap * wrap)
                      + vec3<f32>(0.85, 0.004, 0.030) * 0.26 * pow(1.0 - cos_i, 2.8)
                      + vec3<f32>(0.90, 0.016, 0.012) * 0.55 * bounce_light * bounce_light * cos_i;
            sum += tp * inner * (0.9 + 0.2 * mottled) * (1.0 - f);
            let pick = clamp(f, 0.35, 0.9);
            let coin = select(rand(), first_choice, stratified);
            stratified = false;
            if (coin < pick) {
                // Downward reflections are toned towards the glaze colour so the
                // bright jelly below does not wash out the fruit.
                let under = smoothstep(0.20, -0.35, n.y);
                tp *= mix(vec3<f32>(2.3), vec3<f32>(0.85, 0.16, 0.22), under) * (f / pick);
                rd = rough_reflect(rd, n, 0.004);
            } else {
                tp *= vec3<f32>(0.20, 0.001, 0.005) * ((1.0 - f) / (1.0 - pick));
                rd = cosine_dir(n);
            }
        } else if (hit.id == ID_STEM) {
            let along = clamp((p.y - CHERRY_C.y - 0.2) / 0.8, 0.0, 1.0);
            let col = mix(vec3<f32>(0.16, 0.20, 0.015), vec3<f32>(0.16, 0.035, 0.012), along);
            sum += tp * col * 0.16;
            if (rand() < 0.3) {
                tp *= vec3<f32>(f / 0.3);
                rd = rough_reflect(rd, n, 0.12);
            } else {
                tp *= col * ((1.0 - f) / 0.7) * 2.0;
                rd = cosine_dir(n);
            }
        } else if (hit.id == ID_PEARL) {
            let film = thin_film(cos_i, 340.0 + 500.0 * vnoise(p * 4.0));
            sum += tp * film * 0.05;
            tp *= mix(vec3<f32>(0.85, 0.82, 0.90), film * 1.6, 0.6) * (0.45 + 0.55 * pow(1.0 - cos_i, 3.0));
            rd = rough_reflect(rd, n, 0.02);
        } else {
            let a = atan2(p.z, p.x);
            let film = thin_film(cos_i, 420.0 + 130.0 * sin(a * 2.0 + 0.6));
            tp *= mix(vec3<f32>(0.6, 0.55, 0.7), film * 1.5, 0.75);
            rd = rough_reflect(rd, n, 0.03);
        }
        ro = p + n * 0.003;
        if (max(tp.x, max(tp.y, tp.z)) < 0.003) { break; }
    }
    return Sample(sum, first_id);
}
