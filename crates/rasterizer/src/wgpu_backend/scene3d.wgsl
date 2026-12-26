// The GPU side of `Scene3D`: the vertex stage of `scene3d/raster.rs` and the shading
// model of `scene3d/shading.rs`, function by function. Change them together.
//
// The Rust side prepends the constants both use (`DIELECTRIC_F0`, `PI`, the material and
// light kinds and `SHADOW_NORMAL_OFFSET_TEXELS`). The structs have the layouts of
// `scene3d/frame.rs`.

struct View {
    view_proj: mat4x4<f32>,
    camera: vec4<f32>,
    forward_ortho: vec4<f32>,
    counts: vec4<u32>,
}

struct Instance {
    model: mat4x4<f32>,
    normal: array<vec4<f32>, 3>,
    material: vec4<u32>,
}

struct Material {
    base: vec4<f32>,
    emissive: vec4<f32>,
    params: vec4<f32>,
    blinn: vec4<f32>,
    kind: vec4<u32>,
}

struct Light {
    position_range: vec4<f32>,
    direction_decay: vec4<f32>,
    color: vec4<f32>,
    cone: vec4<f32>,
    kind: vec4<u32>,
}

struct ShadowView {
    view_proj: mat4x4<f32>,
    position_texel: vec4<f32>,
    axis_kind: vec4<f32>,
    bias: vec4<f32>,
}

// The shadow view a shadow pass renders.
struct Caster {
    view_proj: mat4x4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<storage, read> instances: array<Instance>;
@group(0) @binding(2) var<storage, read> materials: array<Material>;
@group(0) @binding(3) var<storage, read> lights: array<Light>;
@group(0) @binding(4) var<storage, read> shadow_views: array<ShadowView>;
@group(0) @binding(5) var shadow_maps: texture_depth_2d_array;
@group(0) @binding(6) var<uniform> caster: Caster;

// ---------------------------------------------------------------------------
// Vertex stages
// ---------------------------------------------------------------------------

struct Surface {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) @interpolate(flat) material: u32,
}

@vertex
fn vs_surface(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @builtin(instance_index) index: u32,
) -> Surface {
    let object = instances[index];
    let world = (object.model * vec4<f32>(position, 1.0)).xyz;
    var n = object.normal[0].xyz * normal.x + object.normal[1].xyz * normal.y
        + object.normal[2].xyz * normal.z;
    let len = sqrt(dot(n, n));
    if len > 1.0e-12 {
        n = n / len;
    }
    var out: Surface;
    out.position = view.view_proj * vec4<f32>(world, 1.0);
    out.world = world;
    out.normal = n;
    out.material = object.material.x;
    return out;
}

@fragment
fn fs_surface(in: Surface, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let flip = select(-1.0, 1.0, front);
    return shade(materials[in.material], in.world, in.normal * flip);
}

@vertex
fn vs_shadow(
    @location(0) position: vec3<f32>,
    @builtin(instance_index) index: u32,
) -> @builtin(position) vec4<f32> {
    let world = (instances[index].model * vec4<f32>(position, 1.0)).xyz;
    return caster.view_proj * vec4<f32>(world, 1.0);
}

// Wireframe quads, already projected and premultiplied.
struct Line {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) color: vec4<f32>,
}

@vertex
fn vs_line(@location(0) clip: vec4<f32>, @location(1) color: vec4<f32>) -> Line {
    var out: Line;
    out.position = clip;
    out.color = color;
    return out;
}

@fragment
fn fs_line(in: Line) -> @location(0) vec4<f32> {
    return in.color;
}

// ---------------------------------------------------------------------------
// Shading: `scene3d/shading.rs`
// ---------------------------------------------------------------------------

fn normalize_or_zero(a: vec3<f32>) -> vec3<f32> {
    let len = sqrt(dot(a, a));
    if len > 1.0e-12 {
        return a * (1.0 / len);
    }
    return vec3<f32>(0.0);
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        return c * 12.92;
    }
    return 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}

// Premultiplied sRGB-encoded colour of a surface point. `normal` is the interpolated
// normal, already flipped for a back face.
fn shade(material: Material, world: vec3<f32>, normal: vec3<f32>) -> vec4<f32> {
    let alpha = material.base.a;
    if material.kind.x == MATERIAL_UNLIT {
        return vec4<f32>(material.base.rgb * alpha, alpha);
    }
    let albedo = material.base.rgb;
    var color = material.emissive.rgb;
    if view.counts.y == 1u {
        color += albedo;
    } else {
        let n = normalize_or_zero(normal);
        var v: vec3<f32>;
        if view.forward_ortho.w > 0.5 {
            v = view.forward_ortho.xyz * -1.0;
        } else {
            v = normalize_or_zero(view.camera.xyz - world);
        }
        for (var i = 0u; i < view.counts.x; i += 1u) {
            let light = lights[i];
            if material.kind.x == MATERIAL_BLINN {
                color += blinn(material, light, albedo, world, n, v);
            } else {
                color += pbr(material, light, albedo, world, n, v);
            }
        }
    }
    let lit = clamp(color, vec3<f32>(0.0), vec3<f32>(1.0));
    let encoded = vec3<f32>(linear_to_srgb(lit.r), linear_to_srgb(lit.g), linear_to_srgb(lit.b));
    return vec4<f32>(encoded * alpha, alpha);
}

fn pbr(
    material: Material,
    light: Light,
    albedo: vec3<f32>,
    world: vec3<f32>,
    n: vec3<f32>,
    v: vec3<f32>,
) -> vec3<f32> {
    let metallic = material.params.x;
    let roughness = material.params.y;
    let n_dot_v = max(dot(n, v), 1.0e-4);
    let f0 = vec3<f32>(DIELECTRIC_F0) + (albedo - vec3<f32>(DIELECTRIC_F0)) * metallic;
    if light.kind.x == LIGHT_AMBIENT {
        // A uniform environment: Lambert plus the split-sum approximation of Karis.
        let env = env_brdf(f0, roughness, n_dot_v);
        let diffuse = albedo * (1.0 - metallic) * (vec3<f32>(1.0) - env);
        return light.color.rgb * (diffuse + env);
    }
    let incoming = incident(light, world);
    if !incoming.lit {
        return vec3<f32>(0.0);
    }
    let l = incoming.direction;
    let n_dot_l = dot(n, l);
    if n_dot_l <= 0.0 || incoming.attenuation <= 0.0 {
        return vec3<f32>(0.0);
    }
    let shadow = shadow_factor(light, world, n);
    if shadow <= 0.0 {
        return vec3<f32>(0.0);
    }
    let h = normalize_or_zero(v + l);
    let n_dot_h = max(dot(n, h), 0.0);
    let v_dot_h = max(dot(v, h), 0.0);
    let a = roughness * roughness;
    let a2 = a * a;
    let denom = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    let distribution = a2 / (PI * denom * denom);
    let gv = n_dot_l * sqrt(n_dot_v * n_dot_v * (1.0 - a2) + a2);
    let gl = n_dot_v * sqrt(n_dot_l * n_dot_l * (1.0 - a2) + a2);
    let visibility = 0.5 / max(gv + gl, 1.0e-5);
    let t = 1.0 - v_dot_h;
    let t5 = t * t * t * t * t;
    let fresnel = f0 + (vec3<f32>(1.0) - f0) * t5;
    let diffuse = (vec3<f32>(1.0) - fresnel) * (1.0 - metallic) * albedo / PI;
    let irradiance = light.color.rgb * incoming.attenuation * (PI * n_dot_l * shadow);
    return (diffuse + distribution * visibility * fresnel) * irradiance;
}

fn blinn(
    material: Material,
    light: Light,
    albedo: vec3<f32>,
    world: vec3<f32>,
    n: vec3<f32>,
    v: vec3<f32>,
) -> vec3<f32> {
    if light.kind.x == LIGHT_AMBIENT {
        return albedo * material.params.z * light.color.rgb;
    }
    let incoming = incident(light, world);
    if !incoming.lit {
        return vec3<f32>(0.0);
    }
    let l = incoming.direction;
    let n_dot_l = dot(n, l);
    if n_dot_l <= 0.0 || incoming.attenuation <= 0.0 {
        return vec3<f32>(0.0);
    }
    let shadow = shadow_factor(light, world, n);
    let h = normalize_or_zero(v + l);
    let n_dot_h = max(dot(n, h), 0.0);
    // `pow(0, x)` is not defined everywhere; the shininess is positive, so it is zero.
    var highlight = 0.0;
    if n_dot_h > 0.0 {
        highlight = pow(n_dot_h, material.blinn.y);
    }
    let specular = material.blinn.x * highlight;
    return (albedo * material.params.w * n_dot_l + vec3<f32>(specular))
        * (light.color.rgb * incoming.attenuation * shadow);
}

struct Incident {
    direction: vec3<f32>,
    attenuation: f32,
    lit: bool,
}

// Direction towards a non-ambient light and its distance and cone falloff.
fn incident(light: Light, world: vec3<f32>) -> Incident {
    let unlit = Incident(vec3<f32>(0.0), 0.0, false);
    if light.kind.x == LIGHT_DIRECTIONAL {
        return Incident(light.direction_decay.xyz * -1.0, 1.0, true);
    }
    let to_light = light.position_range.xyz - world;
    let dist = sqrt(dot(to_light, to_light));
    let range = light.position_range.w;
    if dist <= 1.0e-6 || dist > range {
        return unlit;
    }
    let l = to_light * (1.0 / dist);
    // Here range >= dist > 0.
    let remaining = max(1.0 - dist / range, 0.0);
    var attenuation = 0.0;
    if remaining > 0.0 {
        attenuation = pow(remaining, light.direction_decay.w);
    }
    if light.kind.x == LIGHT_SPOT {
        let cos_angle = -dot(l, light.direction_decay.xyz);
        let inner = light.cone.x;
        let outer = light.cone.y;
        if cos_angle < outer {
            return unlit;
        }
        if inner > outer {
            attenuation *= clamp((cos_angle - outer) / (inner - outer), 0.0, 1.0);
        }
    }
    return Incident(l, attenuation, true);
}

// Split-sum environment BRDF approximation (Karis, "Physically Based Shading on Mobile").
fn env_brdf(f0: vec3<f32>, roughness: f32, n_dot_v: f32) -> vec3<f32> {
    let r = vec4<f32>(
        -roughness + 1.0,
        roughness * -0.0275 + 0.0425,
        roughness * -0.572 + 1.04,
        roughness * 0.022 - 0.04,
    );
    let a004 = min(r.x * r.x, exp2(-9.28 * n_dot_v)) * r.x + r.y;
    let a = -1.04 * a004 + r.z;
    let b = 1.04 * a004 + r.w;
    return clamp(f0 * a + vec3<f32>(b), vec3<f32>(0.0), vec3<f32>(1.0));
}

// Cube face (+X -X +Y -Y +Z -Z) of a direction.
fn cube_face(d: vec3<f32>) -> u32 {
    let a = abs(d);
    if a.x >= a.y && a.x >= a.z {
        return select(0u, 1u, d.x < 0.0);
    } else if a.y >= a.z {
        return 2u + select(0u, 1u, d.y < 0.0);
    }
    return 4u + select(0u, 1u, d.z < 0.0);
}

// Fraction of the light that reaches `world`, filtered over 3x3 texels.
fn shadow_factor(light: Light, world: vec3<f32>, n: vec3<f32>) -> f32 {
    let first = light.kind.y;
    let count = light.kind.z;
    if count == 0u {
        return 1.0;
    }
    let base = shadow_views[first];
    var dist = 1.0;
    if base.axis_kind.w > 0.5 {
        let d = world - base.position_texel.xyz;
        dist = sqrt(dot(d, d));
    }
    let offset = base.position_texel.w * dist * SHADOW_NORMAL_OFFSET_TEXELS;
    let p = world + n * offset;
    var layer = first;
    if count == 6u {
        layer = first + cube_face(p - base.position_texel.xyz);
    }
    let target_view = shadow_views[layer];
    let clip = target_view.view_proj * vec4<f32>(p, 1.0);
    if clip.w <= 0.0 {
        return 1.0;
    }
    let ndc = clip.xyz / clip.w;
    if abs(ndc.x) > 1.0 || abs(ndc.y) > 1.0 || ndc.z < 0.0 || ndc.z > 1.0 {
        return 1.0;
    }
    let size = target_view.bias.z;
    let tx = (ndc.x * 0.5 + 0.5) * size - 0.5;
    let ty = (0.5 - ndc.y * 0.5) * size - 0.5;
    let cx = i32(floor(tx + 0.5));
    let cy = i32(floor(ty + 0.5));
    let reference = ndc.z * (1.0 + target_view.bias.y) + target_view.bias.x;
    let last = i32(size) - 1;
    var lit = 0.0;
    for (var dy = -1; dy <= 1; dy += 1) {
        for (var dx = -1; dx <= 1; dx += 1) {
            let texel = vec2<i32>(clamp(cx + dx, 0, last), clamp(cy + dy, 0, last));
            if reference >= textureLoad(shadow_maps, texel, i32(layer), 0) {
                lit += 1.0;
            }
        }
    }
    return lit / 9.0;
}
