// Progressive SDF path tracer for glossy toy scenes. One dispatch = one sample per pixel of a strip.
// Sources of borrowed code and formulas are named where they are used; licence texts are in
// ../THIRD_PARTY.md.

const PI: f32 = 3.14159265;
const TAU: f32 = 6.2831853;
const EPS: f32 = 0.0006;
const MAX_STEPS: i32 = 110;
const MAX_BOUNCE: i32 = 6;

struct Globals {
  cam_origin: vec4<f32>,   // w: lens radius
  cam_forward: vec4<f32>,  // w: focus distance
  cam_right: vec4<f32>,    // w: tan(half fov x)
  cam_up: vec4<f32>,       // w: tan(half fov y)
  res: vec4<u32>,          // width, height, strip y0, strip y1
  counts: vec4<u32>,       // objects, lights, sample index, seed
  env_top: vec4<f32>,      // w: sweep lift (backdrop self light)
  env_horizon: vec4<f32>,
  env_bottom: vec4<f32>,
  floor_color: vec4<f32>,  // w: floor roughness
  wall_color: vec4<f32>,   // w: cove start (z = -w)
  cyc: vec4<f32>,          // cove radius, floor f0, floor y, strip light strength
}

struct Prim {
  r0: vec4<f32>,
  r1: vec4<f32>,
  r2: vec4<f32>,
  a: vec4<f32>,
  b: vec4<f32>,
  info: vec4<u32>,  // shape, op, material, unused
  k: vec4<f32>,     // blend radius, extra, extra, extra
}

struct Obj {
  bmin: vec4<f32>,  // w: march step scale
  bmax: vec4<f32>,
  info: vec4<u32>,  // first prim, prim count, flags
}

struct Mat {
  color: vec4<f32>,   // rgb, roughness
  color2: vec4<f32>,  // rgb, pattern scale
  info: vec4<f32>,    // kind, ior, emission or glow, f0
  extra: vec4<u32>,   // pattern, first decal, decal count, pearl
}

struct Decal {
  r0: vec4<f32>,
  r1: vec4<f32>,
  r2: vec4<f32>,
  radii: vec4<f32>,  // w: edge softness
  color: vec4<f32>,  // rgb, opacity
}

struct Light {
  center: vec4<f32>,
  u: vec4<f32>,
  v: vec4<f32>,
  emit: vec4<f32>,
}

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var<storage, read> prims: array<Prim>;
@group(0) @binding(2) var<storage, read> objs: array<Obj>;
@group(0) @binding(3) var<storage, read> mats: array<Mat>;
@group(0) @binding(4) var<storage, read> decals: array<Decal>;
@group(0) @binding(5) var<storage, read> lights: array<Light>;
@group(0) @binding(6) var<storage, read_write> accum: array<vec4<f32>>;

// ---------------------------------------------------------------- sampling

var<private> rng_seed: u32;
var<private> rng_index: u32;
var<private> rng_dim: u32;

// `lowbias32` from skeeto/hash-prospector (Unlicense).
fn hash_u32(v: u32) -> u32 {
  var x = v;
  x ^= x >> 16u;
  x *= 0x7feb352du;
  x ^= x >> 15u;
  x *= 0x846ca68bu;
  x ^= x >> 16u;
  return x;
}

// Owen's nested uniform scramble ("Randomly Permuted (t,m,s)-Nets and (t,s)-Sequences", 1995) of
// the binary fraction whose first digit is bit 31 of `x`, applied to its leading `digits` digits.
// Digit k, counted from the top, is flipped by a pseudo-random bit that depends only on `key` and
// the k digits above it. Each such prefix is a node of a binary tree, numbered like a heap: the
// root is 1 and the children of node n are 2n and 2n + 1, so a node number is a one followed by
// the digits that lead to it.
fn owen_scramble(x: u32, key: u32, digits: u32) -> u32 {
  // A one above the digits of `x`, so that each shift below leaves a node number.
  let path = (x >> 1u) | 0x80000000u;
  var flips = 0u;
  for (var k = 0u; k < digits; k++) {
    let node = path >> (31u - k);
    flips |= (hash_u32(key ^ (node * 0x9e3779b9u)) >> 31u) << (31u - k);
  }
  return x ^ flips;
}

// The second dimension of Sobol's sequence (1967). Its generator matrix is Pascal's triangle
// modulo 2, so by Lucas' theorem digit j of the point is the parity of the index bits at all
// positions whose number contains j. Five butterfly steps add them up.
fn sobol_second(index: u32) -> u32 {
  var parity = index;
  parity ^= (parity >> 1u) & 0x55555555u;
  parity ^= (parity >> 2u) & 0x33333333u;
  parity ^= (parity >> 4u) & 0x0f0f0f0fu;
  parity ^= (parity >> 8u) & 0x00ff00ffu;
  parity ^= parity >> 16u;
  return reverseBits(parity);
}

// The next two-dimensional sample: a point of the (0,2)-sequence (bit-reversed index and
// `sobol_second`), scrambled per pixel and dimension. Scrambling the index as well shuffles it,
// which lets every path dimension reuse the same sequence (arrangement described by B. Burley,
// "Practical Hash-based Owen Scrambling", 2020; no code is taken from it).
fn rnd2() -> vec2<f32> {
  rng_dim += 1u;
  let key = hash_u32(rng_seed ^ (rng_dim * 0x9e3779b9u));
  let index = owen_scramble(rng_index, key, 32u);
  // 24 digits are kept, so the rest need no scrambling.
  let x = owen_scramble(reverseBits(index), hash_u32(key ^ 0xa511e9b3u), 24u);
  let y = owen_scramble(sobol_second(index), hash_u32(key ^ 0x63d83595u), 24u);
  return vec2<f32>(f32(x >> 8u), f32(y >> 8u)) * (1.0 / 16777216.0);
}

// ---------------------------------------------------------------- distance functions
//
// smin, sd_ellipsoid, sd_round_box, sd_round_cone, sd_star2, sd_heart2, the extrusion in
// inflate, and the torus and capped torus cases of prim_dist follow the code
// published by Inigo Quilez (iquilezles.org), MIT License, Copyright (c) Inigo Quilez.

fn dot2v(v: vec2<f32>) -> f32 { return dot(v, v); }

fn smin(a: f32, b: f32, k: f32) -> f32 {
  let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
  return mix(b, a, h) - k * h * (1.0 - h);
}

fn sd_ellipsoid(p: vec3<f32>, r: vec3<f32>) -> f32 {
  let k0 = length(p / r);
  let k1 = length(p / (r * r));
  if (k1 < 1e-6) { return -min(r.x, min(r.y, r.z)); }
  return k0 * (k0 - 1.0) / k1;
}

fn sd_round_box(p: vec3<f32>, b: vec3<f32>, r: f32) -> f32 {
  let q = abs(p) - b + vec3<f32>(r);
  return length(max(q, vec3<f32>(0.0))) + min(max(q.x, max(q.y, q.z)), 0.0) - r;
}

fn sd_round_cone(p: vec3<f32>, a: vec3<f32>, b: vec3<f32>, r1: f32, r2: f32) -> f32 {
  let ba = b - a;
  let l2 = dot(ba, ba);
  let rr = r1 - r2;
  let a2 = l2 - rr * rr;
  let il2 = 1.0 / l2;
  let pa = p - a;
  let y = dot(pa, ba);
  let z = y - l2;
  let w = pa * l2 - ba * y;
  let x2 = dot(w, w);
  let y2 = y * y * l2;
  let z2 = z * z * l2;
  let k = sign(rr) * rr * rr * x2;
  if (sign(z) * a2 * z2 > k) { return sqrt(x2 + z2) * il2 - r2; }
  if (sign(y) * a2 * y2 < k) { return sqrt(x2 + y2) * il2 - r1; }
  return (sqrt(x2 * a2 * il2) + y * rr) * il2 - r1;
}

// Rounded extrusion of a 2D distance, with a pillow-like dome toward the interior.
fn inflate(d2: f32, z: f32, half_t: f32, bevel: f32, dome: f32, dome_w: f32) -> f32 {
  let depth = clamp(-d2 / dome_w, 0.0, 1.0);
  let h = max(half_t - bevel, 0.0) + dome * sqrt(depth * (2.0 - depth));
  let q = vec2<f32>(d2 + bevel, abs(z) - h);
  return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - bevel;
}

fn sd_star2(p0: vec2<f32>, r: f32, rf: f32) -> f32 {
  let k1 = vec2<f32>(0.809016994, -0.587785252);
  let k2 = vec2<f32>(-k1.x, k1.y);
  var p = vec2<f32>(abs(p0.x), p0.y);
  p -= 2.0 * max(dot(k1, p), 0.0) * k1;
  p -= 2.0 * max(dot(k2, p), 0.0) * k2;
  p.x = abs(p.x);
  p.y -= r;
  let ba = rf * vec2<f32>(-k1.y, k1.x) - vec2<f32>(0.0, 1.0);
  let h = clamp(dot(p, ba) / dot(ba, ba), 0.0, r);
  return length(p - ba * h) * sign(p.y * ba.x - p.x * ba.y);
}

fn sd_heart2(p0: vec2<f32>) -> f32 {
  let p = vec2<f32>(abs(p0.x), p0.y);
  if (p.y + p.x > 1.0) {
    return sqrt(dot2v(p - vec2<f32>(0.25, 0.75))) - 0.35355339;
  }
  return sqrt(min(dot2v(p - vec2<f32>(0.0, 1.0)), dot2v(p - vec2<f32>(0.5 * max(p.x + p.y, 0.0))))) * sign(p.x - p.y);
}

fn sd_petal_flower(p: vec3<f32>, n: f32, len: f32, r_in: f32, r_out: f32, flat_z: f32, cup: f32, blend: f32) -> f32 {
  let an = TAU / n;
  let sec = round(atan2(p.y, p.x) / an);
  var d = 1e9;
  for (var j = -1; j <= 1; j++) {
    let a = (sec + f32(j)) * an;
    let c = cos(a);
    let s = sin(a);
    var q = vec3<f32>(c * p.x + s * p.y, -s * p.x + c * p.y, p.z);
    q.z -= cup * q.x * q.x;
    q.z /= flat_z;
    let e = sd_round_cone(q, vec3<f32>(r_in * 0.5, 0.0, 0.0), vec3<f32>(len, 0.0, 0.0), r_in, r_out) * flat_z;
    d = smin(d, e, blend);
  }
  return d;
}

fn prim_local(i: u32, p: vec3<f32>) -> vec3<f32> {
  let r0 = prims[i].r0;
  let r1 = prims[i].r1;
  let r2 = prims[i].r2;
  return vec3<f32>(dot(r0.xyz, p) + r0.w, dot(r1.xyz, p) + r1.w, dot(r2.xyz, p) + r2.w);
}

fn prim_dist(i: u32, wp: vec3<f32>) -> f32 {
  let p = prim_local(i, wp);
  let a = prims[i].a;
  let b = prims[i].b;
  switch prims[i].info.x {
    case 0u: { return length(p) - a.x; }
    case 1u: { return sd_ellipsoid(p, a.xyz); }
    case 2u: { return sd_round_box(p, a.xyz, a.w); }
    case 3u: { return sd_round_cone(p, a.xyz, b.xyz, a.w, b.w); }
    case 4u: { return length(vec2<f32>(length(p.xz) - a.x, p.y)) - a.y; }
    case 6u: { return sd_petal_flower(p, a.x, a.y, a.z, a.w, b.x, b.y, b.z); }
    case 7u: {
      let d2 = sd_star2(p.xy, a.x, a.y) - a.x * 0.08;
      return inflate(d2, p.z, a.z, a.w, b.x, a.x * 0.45);
    }
    case 8u: {
      let s = a.x;
      let d2 = sd_heart2(p.xy / s + vec2<f32>(0.0, 0.56)) * s;
      return inflate(d2, p.z, a.y, a.z, a.w, s * 0.35);
    }
    case 9u: {
      let ang = atan2(p.y, p.x);
      let d2 = length(p.xy) - a.x * (1.0 + a.y * cos(a.z * ang));
      return inflate(d2, p.z, a.w, b.x, b.y, a.x * 0.6);
    }
    case 10u: {
      let sc = vec2<f32>(sin(a.x), cos(a.x));
      let q = vec3<f32>(abs(p.x), p.y, p.z);
      var k = length(q.xy);
      if (sc.y * q.x > sc.x * q.y) { k = dot(q.xy, sc); }
      return sqrt(max(dot(q, q) + a.y * a.y - 2.0 * a.y * k, 0.0)) - a.z;
    }
    case 11u: {
      let th = atan2(p.z, p.x) / TAU;
      let n = round(p.y / a.z - th);
      var d = 1e9;
      // neighbouring windings too, so the clamped ends never overestimate
      for (var j = -1; j <= 1; j++) {
        let t = clamp(n + f32(j) + th, 0.0, a.w);
        let ang = t * TAU;
        d = min(d, length(p - vec3<f32>(a.x * cos(ang), a.z * t, a.x * sin(ang))));
      }
      return d - a.y;
    }
    default: { return 1e9; }
  }
}

fn map_obj(oi: u32, p: vec3<f32>) -> f32 {
  let first = objs[oi].info.x;
  let last = first + objs[oi].info.y;
  var d = 1e9;
  for (var i = first; i < last; i++) {
    let dp = prim_dist(i, p);
    let op = prims[i].info.y;
    if (op == 0u) { d = min(d, dp); }
    else { d = smin(d, dp, prims[i].k.x); }
  }
  return d;
}

// Which primitive owns the surface point (decides material and local pattern space).
fn owner_prim(oi: u32, p: vec3<f32>) -> u32 {
  let first = objs[oi].info.x;
  let last = first + objs[oi].info.y;
  var d = 1e9;
  var best = first;
  for (var i = first; i < last; i++) {
    let dp = prim_dist(i, p);
    let op = prims[i].info.y;
    if (op == 0u) {
      if (dp < d) { d = dp; best = i; }
    } else {
      if (dp < d) { best = i; }
      d = smin(d, dp, prims[i].k.x);
    }
  }
  return best;
}

// Tetrahedron normal estimate; this loop form is the one in I. Quilez, "Normals for an SDF"
// (MIT License), where it is credited to Klems, after an idea by tdhooper.
fn obj_normal(oi: u32, p: vec3<f32>) -> vec3<f32> {
  var n = vec3<f32>(0.0);
  let h = 0.0008;
  for (var i = 0u; i < 4u; i++) {
    let e = 0.5773 * (2.0 * vec3<f32>(f32(((i + 3u) >> 1u) & 1u), f32((i >> 1u) & 1u), f32(i & 1u)) - vec3<f32>(1.0));
    n += e * map_obj(oi, p + e * h);
  }
  return normalize(n);
}

fn box_range(oi: u32, ro: vec3<f32>, inv: vec3<f32>) -> vec2<f32> {
  let t0 = (objs[oi].bmin.xyz - ro) * inv;
  let t1 = (objs[oi].bmax.xyz - ro) * inv;
  let lo = min(t0, t1);
  let hi = max(t0, t1);
  return vec2<f32>(max(lo.x, max(lo.y, lo.z)), min(hi.x, min(hi.y, hi.z)));
}

fn march_obj(oi: u32, ro: vec3<f32>, rd: vec3<f32>, t0: f32, t1: f32) -> f32 {
  let step_scale = objs[oi].bmin.w;
  var t = t0;
  for (var i = 0; i < MAX_STEPS; i++) {
    let d = map_obj(oi, ro + rd * t);
    if (d < EPS) { return t; }
    t += max(d * step_scale, EPS * 0.5);
    if (t > t1) { return -1.0; }
  }
  return -1.0;
}

// ---------------------------------------------------------------- scene intersection

struct Hit {
  t: f32,
  kind: u32,  // 0 miss, 1 object, 2 studio sweep, 3 light
  idx: u32,
  n: vec3<f32>,
}

fn light_falloff(a: f32, b: f32) -> f32 {
  let a2 = a * a;
  let b2 = b * b;
  return (1.0 - 0.7 * a2 * a2 * a2) * (1.0 - 0.7 * b2 * b2 * b2);
}

fn intersect(ro: vec3<f32>, rd: vec3<f32>, with_lights: bool) -> Hit {
  var h = Hit(1e9, 0u, 0u, vec3<f32>(0.0, 1.0, 0.0));
  // studio sweep: floor, quarter cylinder cove, back wall
  let fy = g.cyc.z;
  let rc = g.cyc.x;
  let zc = -g.wall_color.w;
  if (rd.y < -1e-5) {
    let t = (fy - ro.y) / rd.y;
    if (t > 0.0 && ro.z + rd.z * t >= zc) { h = Hit(t, 2u, 0u, vec3<f32>(0.0, 1.0, 0.0)); }
  }
  if (rd.z < -1e-5) {
    let t = (zc - rc - ro.z) / rd.z;
    if (t > 0.0 && t < h.t && ro.y + rd.y * t >= fy + rc) { h = Hit(t, 2u, 0u, vec3<f32>(0.0, 0.0, 1.0)); }
  }
  {
    let o = vec2<f32>(ro.y - (fy + rc), ro.z - zc);
    let d = vec2<f32>(rd.y, rd.z);
    let qa = dot(d, d);
    let qb = dot(o, d);
    let qc = dot(o, o) - rc * rc;
    let disc = qb * qb - qa * qc;
    if (disc > 0.0 && qa > 1e-8) {
      let t = (-qb + sqrt(disc)) / qa;
      let q = o + d * t;
      if (t > 0.0 && t < h.t && q.x <= 0.0 && q.y <= 0.0) {
        h = Hit(t, 2u, 0u, normalize(vec3<f32>(0.0, -q.x, -q.y)));
      }
    }
  }
  let inv = 1.0 / rd;
  let nobj = g.counts.x;
  for (var i = 0u; i < nobj; i++) {
    let r = box_range(i, ro, inv);
    let t0 = max(r.x, 0.0);
    let t1 = min(r.y, h.t);
    if (t0 < t1) {
      let t = march_obj(i, ro, rd, t0, t1);
      if (t >= 0.0 && t < h.t) { h = Hit(t, 1u, i, vec3<f32>(0.0)); }
    }
  }
  if (with_lights) {
    let nl = g.counts.y;
    for (var i = 0u; i < nl; i++) {
      let c = lights[i].center.xyz;
      let u = lights[i].u.xyz;
      let v = lights[i].v.xyz;
      let n = normalize(cross(u, v));
      let den = dot(rd, n);
      if (abs(den) < 1e-5) { continue; }
      let t = dot(c - ro, n) / den;
      if (t <= 0.0 || t >= h.t) { continue; }
      let q = ro + rd * t - c;
      let a = dot(q, u) / dot(u, u);
      let b = dot(q, v) / dot(v, v);
      if (abs(a) <= 1.0 && abs(b) <= 1.0) { h = Hit(t, 3u, i, n); }
    }
  }
  return h;
}

// Transmittance toward a light; jelly objects tint instead of blocking.
fn shadow(ro: vec3<f32>, rd: vec3<f32>, tmax: f32) -> vec3<f32> {
  let inv = 1.0 / rd;
  let nobj = g.counts.x;
  var vis = vec3<f32>(1.0);
  for (var i = 0u; i < nobj; i++) {
    if ((objs[i].info.z & 1u) != 0u) { continue; }  // bokeh lamps cast no shadow
    let r = box_range(i, ro, inv);
    let t0 = max(r.x, 0.0);
    let t1 = min(r.y, tmax);
    if (t0 < t1) {
      let t = march_obj(i, ro, rd, t0, t1);
      if (t >= 0.0) {
        let m = prims[objs[i].info.x].info.z;
        if (mats[m].info.x == 2.0) {
          vis *= 0.25 + 0.6 * mats[m].color.rgb;
        } else {
          return vec3<f32>(0.0);
        }
      }
    }
  }
  return vis;
}

// ---------------------------------------------------------------- shading

struct Surf {
  n: vec3<f32>,
  albedo: vec3<f32>,
  f0: vec3<f32>,
  alpha: f32,
  diffuse: f32,
  ps: f32,
  spec: f32,  // specular weight, 0 makes a pure matte surface
}

// Schlick (1994) Fresnel approximation.
fn fresnel(f0: vec3<f32>, c: f32) -> vec3<f32> {
  let m = clamp(1.0 - c, 0.0, 1.0);
  let m2 = m * m;
  return f0 + (vec3<f32>(1.0) - f0) * (m2 * m2 * m);
}

fn lum(c: vec3<f32>) -> f32 { return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722)); }

// GGX distribution (Walter et al. 2007) with height-correlated Smith masking (Heitz 2014).
fn smith_lambda(nx: f32, a2: f32) -> f32 {
  let c2 = max(nx * nx, 1e-6);
  return 0.5 * (sqrt(1.0 + a2 * (1.0 - c2) / c2) - 1.0);
}

// Returns (BRDF * cos, pdf).
fn bsdf_eval(s: Surf, wo: vec3<f32>, wi: vec3<f32>) -> vec4<f32> {
  let nl = dot(s.n, wi);
  let nv = max(dot(s.n, wo), 1e-4);
  if (nl <= 0.0) { return vec4<f32>(0.0); }
  let h = normalize(wo + wi);
  let nh = max(dot(s.n, h), 0.0);
  let vh = max(dot(wo, h), 0.0);
  let a2 = s.alpha * s.alpha;
  let den = nh * nh * (a2 - 1.0) + 1.0;
  let D = a2 / (PI * den * den);
  let lv = smith_lambda(nv, a2);
  let ll = smith_lambda(nl, a2);
  let F = s.spec * fresnel(s.f0, vh);
  let spec = F * (D / ((1.0 + lv + ll) * 4.0 * nv * nl));
  let kd = s.diffuse * (1.0 - s.spec * fresnel(s.f0, nv).y) * (1.0 - s.spec * fresnel(s.f0, nl).y);
  let diff = s.albedo * (kd / PI);
  let pdf_spec = D / ((1.0 + lv) * 4.0 * nv);
  let pdf = s.ps * pdf_spec + (1.0 - s.ps) * nl / PI;
  return vec4<f32>((spec + diff) * nl, pdf);
}

// Right-handed orthonormal frame (t, b, n) around the unit vector n: one Gram-Schmidt step from a
// coordinate axis that is far from parallel to n.
fn basis(n: vec3<f32>) -> mat3x3<f32> {
  let helper = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(n.x) < 0.5);
  let t = normalize(helper - n * dot(n, helper));
  return mat3x3<f32>(t, cross(n, t), n);
}

// A GGX micronormal drawn from the distribution of normals visible from `v`, in the local frame
// where z is the surface normal. `a` is the GGX width.
//
// GGX is the distribution of normals of an ellipsoid with semi-axes (1, 1, a). Scaling directions
// by (a, a, 1) turns that ellipsoid into a unit hemisphere. A mirror sphere spreads a parallel
// beam evenly over all directions, because the area it shows to the beam, (v.h) dh, is a quarter
// of the reflected solid angle. So the reflections off the upper hemisphere are uniform on the
// spherical cap o.z > -v.z: sample that cap, take the half vector and scale it back. Dupuy and
// Benyoub (2023) use the same property; this is written from the geometry. The reflected
// direction has density D(h) G1(v) / (4 v.z), the specular term of the density in `bsdf_eval`.
fn visible_normal(v: vec3<f32>, a: f32, u: vec2<f32>) -> vec3<f32> {
  // The view direction as the hemisphere sees it.
  let s = normalize(vec3<f32>(a * v.x, a * v.y, v.z));
  // Uniform on a sphere means uniform in height.
  let z = 1.0 - u.x * (1.0 + s.z);
  let r = sqrt(max((1.0 - z) * (1.0 + z), 0.0));
  let phi = TAU * u.y;
  let h = s + vec3<f32>(r * cos(phi), r * sin(phi), z);
  // A normal goes back with the inverse transpose of the scaling.
  return normalize(vec3<f32>(a * h.x, a * h.y, max(h.z, 1e-6)));
}

// GGX visible-normal sampling, or cosine sampling.
fn bsdf_sample(s: Surf, wo: vec3<f32>, lobe: f32, u: vec2<f32>) -> vec3<f32> {
  let m = basis(s.n);
  if (lobe >= s.ps) {
    let r = sqrt(u.x);
    let ph = TAU * u.y;
    return m * vec3<f32>(r * cos(ph), r * sin(ph), sqrt(max(1.0 - u.x, 0.0)));
  }
  let v = vec3<f32>(dot(wo, m[0]), dot(wo, m[1]), dot(wo, m[2]));
  let h = visible_normal(vec3<f32>(v.xy, max(v.z, 1e-4)), s.alpha, u);
  return reflect(-wo, m * h);
}

fn env(d: vec3<f32>) -> vec3<f32> {
  var c = mix(g.env_horizon.rgb, g.env_top.rgb, smoothstep(0.0, 0.75, d.y));
  c = mix(c, g.env_bottom.rgb, smoothstep(0.0, 0.45, -d.y));
  // two soft vertical strip boxes that only exist in reflections
  let az = atan2(d.x, d.z);
  let band = smoothstep(-0.15, 0.1, d.y) * (1.0 - smoothstep(0.45, 0.75, d.y));
  let a = (az - 1.75) / 0.16;
  let b = (az + 2.2) / 0.3;
  c += vec3<f32>(g.cyc.w) * band * (exp(-a * a * a * a) + 0.6 * exp(-b * b * b * b));
  return c;
}

fn pattern_color(m: u32, lp: vec3<f32>) -> vec3<f32> {
  let c1 = mats[m].color.rgb;
  let c2 = mats[m].color2.rgb;
  let sc = mats[m].color2.w;
  var w = 0.0;
  switch mats[m].extra.x {
    case 1u: { w = step(0.5, fract(lp.y * sc)); }
    case 2u: {
      let q = fract(lp * sc + vec3<f32>(0.25)) - vec3<f32>(0.5);
      w = 1.0 - step(0.27, length(q));
    }
    case 3u: { w = step(0.5, fract(atan2(lp.y, lp.x) / TAU * 5.0 + length(lp.xy) * sc)); }
    case 4u: { w = step(0.5, fract(atan2(lp.z, lp.x) / TAU * sc)); }
    default: {}
  }
  return mix(c1, c2, w);
}

fn apply_decals(m: u32, p: vec3<f32>, base: vec3<f32>) -> vec3<f32> {
  var c = base;
  let first = mats[m].extra.y;
  let last = first + mats[m].extra.z;
  for (var i = first; i < last; i++) {
    let r0 = decals[i].r0;
    let r1 = decals[i].r1;
    let r2 = decals[i].r2;
    let q = vec3<f32>(dot(r0.xyz, p) + r0.w, dot(r1.xyz, p) + r1.w, dot(r2.xyz, p) + r2.w);
    let rad = decals[i].radii;
    let l = length(q / rad.xyz);
    let w = (1.0 - smoothstep(1.0 - rad.w, 1.0 + rad.w, l)) * decals[i].color.a;
    c = mix(c, decals[i].color.rgb, w);
  }
  return c;
}

fn clamp_lum(c: vec3<f32>, m: f32) -> vec3<f32> {
  let l = lum(c);
  if (l > m) { return c * (m / l); }
  return c;
}

struct Path {
  radiance: vec3<f32>,
  albedo: vec3<f32>,
  normal: vec3<f32>,
  depth: f32,
}

fn trace(ro0: vec3<f32>, rd0: vec3<f32>) -> Path {
  var out = Path(vec3<f32>(0.0), vec3<f32>(1.0), vec3<f32>(0.0), 100.0);
  var ro = ro0;
  var rd = rd0;
  var thr = vec3<f32>(1.0);
  var L = vec3<f32>(0.0);
  var prev_pdf = 0.0;
  var delta = true;   // ray came from the camera or a perfect interface
  var sharp = true;   // ray may show emissive props
  var have_aov = false;
  let nl = g.counts.y;

  for (var bounce = 0; bounce < MAX_BOUNCE; bounce++) {
    let h = intersect(ro, rd, bounce > 0);
    var clamp_max = 1000.0;
    if (bounce > 0) { clamp_max = 6.0; }
    if (h.kind == 0u) {
      L += clamp_lum(thr * env(rd), clamp_max + 4.0);
      break;
    }
    let p = ro + rd * h.t;
    if (h.kind == 3u) {
      let c = lights[h.idx].center.xyz;
      let u = lights[h.idx].u.xyz;
      let v = lights[h.idx].v.xyz;
      let q = p - c;
      let le = lights[h.idx].emit.rgb * light_falloff(dot(q, u) / dot(u, u), dot(q, v) / dot(v, v));
      var w = 1.0;
      if (!delta) {
        let area = 4.0 * length(cross(u, v));
        let pl = h.t * h.t / (area * max(abs(dot(h.n, rd)), 1e-4) * f32(nl));
        w = prev_pdf * prev_pdf / (prev_pdf * prev_pdf + pl * pl);
      }
      L += clamp_lum(thr * le * w, clamp_max);
      break;
    }

    var n = h.n;
    var base: vec3<f32>;
    var alpha: f32;
    var f0: vec3<f32>;
    var diffuse = 1.0;
    var kind = 0.0;
    var mi = 0u;
    var spec_weight = 1.0;

    if (h.kind == 2u) {
      let t = smoothstep(0.0, g.cyc.x * 1.6, p.y - g.cyc.z);
      base = mix(g.floor_color.rgb, g.wall_color.rgb, t);
      // glossy near the subject, fading to a matte sweep so the cove never shows
      let back = smoothstep(g.wall_color.w - 4.5, g.wall_color.w - 0.5, -p.z);
      let rough = mix(g.floor_color.w, 0.6, back);
      alpha = rough * rough;
      f0 = vec3<f32>(g.cyc.y);
      spec_weight = 1.0 - back;
      L += thr * base * g.env_top.w * back;
    } else {
      n = obj_normal(h.idx, p);
      let pi = owner_prim(h.idx, p);
      mi = prims[pi].info.z;
      kind = mats[mi].info.x;
      base = pattern_color(mi, prim_local(pi, p));
      base = apply_decals(mi, p, base);
      let rough = mats[mi].color.w;
      alpha = max(rough * rough, 0.002);
      f0 = vec3<f32>(mats[mi].info.w);
      if (kind == 1.0) { f0 = base; diffuse = 0.0; }
    }
    if (dot(n, rd) > 0.0) { n = -n; }
    let wo = -rd;

    if (!have_aov && kind != 2.0) {
      have_aov = true;
      out.albedo = base;
      out.normal = n;
      out.depth = h.t;
    }

    if (kind == 3.0) {
      if (sharp) { L += clamp_lum(thr * base * mats[mi].info.z, clamp_max + 6.0); }
      break;
    }

    if (kind == 2.0) {
      // jelly: thin dielectric coat, refraction, Beer-Lambert absorption, a little inner glow
      let ior = mats[mi].info.y;
      let r0 = (1.0 - ior) * (1.0 - ior) / ((1.0 + ior) * (1.0 + ior));
      let F = fresnel(vec3<f32>(r0), dot(wo, n)).x;
      let u = rnd2();
      delta = true;
      sharp = true;
      if (u.x < F) {
        rd = reflect(rd, n);
        ro = p + n * (EPS * 5.0);
        continue;
      }
      var dir = refract(rd, n, 1.0 / ior);
      var q = p - n * (EPS * 6.0);
      var dist = 0.0;
      let oi = h.idx;
      let pick = rnd2();
      for (var k = 0; k < 4; k++) {
        var t = 0.0;
        for (var s = 0; s < 80; s++) {
          let d = map_obj(oi, q + dir * t);
          if (d > -EPS) { break; }
          t += max(-d * objs[oi].bmin.w, EPS * 2.0);
        }
        let x = q + dir * t;
        dist += t;
        let nx = obj_normal(oi, x);
        let out_dir = refract(dir, -nx, ior);
        let fr = fresnel(vec3<f32>(r0), abs(dot(dir, nx))).x;
        if (dot(out_dir, out_dir) > 0.0 && (k == 3 || fract(pick.x + f32(k) * 0.618034) > fr)) {
          dir = out_dir;
          q = x + nx * (EPS * 6.0);
          break;
        }
        dir = reflect(dir, -nx);
        q = x - nx * (EPS * 6.0);
      }
      let sigma = -log(max(base, vec3<f32>(0.02))) * mats[mi].color.w;
      let absorb = exp(-sigma * dist);
      L += clamp_lum(thr * base * mats[mi].info.z * (1.0 - exp(-dist * 3.0)), clamp_max);
      thr *= absorb;
      ro = q;
      rd = dir;
      continue;
    }

    // pearl coat: view-angle dependent tint of the specular lobe
    // The tint is I. Quilez's cosine palette a + b*cos(2*pi*(c*t + d)) (MIT License).
    if (h.kind == 1u && mats[mi].extra.w == 1u) {
      let c = clamp(dot(n, wo), 0.0, 1.0);
      let tint = vec3<f32>(0.5) + 0.5 * cos(TAU * (vec3<f32>(0.0, 0.33, 0.67) + vec3<f32>(c * 1.3 + 0.1)));
      f0 = mix(vec3<f32>(0.08), tint, 0.55);
    }

    let fv = lum(fresnel(f0, dot(n, wo)));
    var ps = clamp(fv * 2.0 + 0.18, 0.2, 0.6);
    if (diffuse == 0.0) { ps = 1.0; }
    ps *= spec_weight;
    let s = Surf(n, base, f0, alpha, diffuse, ps, spec_weight);
    let origin = p + n * (EPS * 4.0);

    // Light and BSDF samples are combined with the power heuristic (Veach and Guibas 1995).
    // next event estimation
    {
      let sel = rnd2();
      let uv = rnd2();
      let li = min(u32(sel.x * f32(nl)), nl - 1u);
      let c = lights[li].center.xyz;
      let u = lights[li].u.xyz;
      let v = lights[li].v.xyz;
      let ab = uv * 2.0 - vec2<f32>(1.0);
      let q = c + u * ab.x + v * ab.y;
      var wi = q - origin;
      let dist = length(wi);
      wi /= dist;
      if (dot(n, wi) > 0.0) {
        let e = bsdf_eval(s, wo, wi);
        let ln = normalize(cross(u, v));
        let area = 4.0 * length(cross(u, v));
        let pl = dist * dist / (area * max(abs(dot(ln, wi)), 1e-4) * f32(nl));
        let w = pl * pl / (pl * pl + e.w * e.w);
        let le = lights[li].emit.rgb * light_falloff(ab.x, ab.y);
        let vis = shadow(origin, wi, dist);
        L += clamp_lum(thr * e.rgb * le * vis * (w / pl), clamp_max + 4.0);
      }
    }

    let lobe = rnd2();
    let u2 = rnd2();
    let wi = bsdf_sample(s, wo, lobe.x, u2);
    let e = bsdf_eval(s, wo, wi);
    if (e.w <= 1e-7) { break; }
    thr *= e.rgb / e.w;
    prev_pdf = e.w;
    delta = false;
    sharp = lobe.x < ps && alpha < 0.1;
    ro = origin;
    rd = wi;

    if (bounce >= 2) {
      let q = clamp(max(thr.x, max(thr.y, thr.z)), 0.05, 0.95);
      if (lobe.y > q) { break; }
      thr /= q;
    }
  }
  out.radiance = L;
  return out;
}

fn finite3(v: vec3<f32>) -> vec3<f32> {
  let b = bitcast<vec3<u32>>(v) & vec3<u32>(0x7f800000u);
  if (any(b == vec3<u32>(0x7f800000u))) { return vec3<f32>(0.0); }
  return v;
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
  let w = g.res.x;
  let y = id.y + g.res.z;
  if (id.x >= w || y >= g.res.w) { return; }
  let pixel = y * w + id.x;
  rng_seed = hash_u32(pixel ^ hash_u32(g.counts.w));
  rng_index = g.counts.z;
  rng_dim = 0u;

  let jitter = rnd2();
  let lens = rnd2();
  // triangle filter, +-1 pixel
  var jt: vec2<f32>;
  let j = jitter * 2.0;
  if (j.x < 1.0) { jt.x = sqrt(j.x) - 1.0; } else { jt.x = 1.0 - sqrt(max(2.0 - j.x, 0.0)); }
  if (j.y < 1.0) { jt.y = sqrt(j.y) - 1.0; } else { jt.y = 1.0 - sqrt(max(2.0 - j.y, 0.0)); }
  let px = (vec2<f32>(f32(id.x), f32(y)) + vec2<f32>(0.5) + jt * 0.75) / vec2<f32>(f32(w), f32(g.res.y));
  let ndc = vec2<f32>(px.x * 2.0 - 1.0, 1.0 - px.y * 2.0);
  let dir = normalize(g.cam_forward.xyz + g.cam_right.xyz * (ndc.x * g.cam_right.w) + g.cam_up.xyz * (ndc.y * g.cam_up.w));
  let focus = g.cam_origin.xyz + dir * (g.cam_forward.w / dot(dir, g.cam_forward.xyz));
  let r = sqrt(lens.x) * g.cam_origin.w;
  let ph = TAU * lens.y;
  let ro = g.cam_origin.xyz + g.cam_right.xyz * (r * cos(ph)) + g.cam_up.xyz * (r * sin(ph));
  let rd = normalize(focus - ro);

  let path = trace(ro, rd);
  let i = pixel * 3u;
  accum[i] += vec4<f32>(finite3(path.radiance), 1.0);
  accum[i + 1u] += vec4<f32>(finite3(path.albedo), path.depth);
  let l = lum(finite3(path.radiance));
  accum[i + 2u] += vec4<f32>(finite3(path.normal), l * l);
}
