// Scene3D drawing of the Metal executor.
//
// The vertex stage mirrors `raster.rs::vertex_stage` and the shading mirrors `shading.rs`
// function by function; a change there needs the same change here, and the parity tests
// check it. `scene3d.rs` prepends the constants of `frame.rs` and `shading.rs` as
// `#define`s, so they cannot drift apart.

#include <metal_stdlib>
using namespace metal;

// ---------------------------------------------------------------------------
// Layouts of `frame.rs`
// ---------------------------------------------------------------------------

struct Vertex3D {
    packed_float3 position;
    packed_float3 normal;
};

struct InstanceData {
    float4x4 model;
    float4 normal[3];
    uint4 material;
};

struct MaterialData {
    float4 base;
    float4 emissive;
    float4 params;
    float4 blinn;
    uint4 kind;
};

struct LightData {
    float4 position_range;
    float4 direction_decay;
    float4 color;
    float4 cone;
    uint4 kind;
};

struct ShadowViewData {
    float4x4 view_proj;
    float4 position_texel;
    float4 axis_kind;
    float4 bias;
};

struct ViewData {
    float4x4 view_proj;
    float4 camera;
    float4 forward_ortho;
    uint4 counts;
};

struct LineVertex {
    float4 clip;
    float4 color;
};

static_assert(sizeof(Vertex3D) == 24, "Vertex3D layout");
static_assert(sizeof(InstanceData) == 128, "InstanceData layout");
static_assert(sizeof(MaterialData) == 80, "MaterialData layout");
static_assert(sizeof(LightData) == 80, "LightData layout");
static_assert(sizeof(ShadowViewData) == 112, "ShadowViewData layout");
static_assert(sizeof(ViewData) == 112, "ViewData layout");
static_assert(sizeof(LineVertex) == 32, "LineVertex layout");

// ---------------------------------------------------------------------------
// Vertex stages
// ---------------------------------------------------------------------------

struct WorldVertex {
    float3 position;
    float3 normal;
};

static inline WorldVertex transform_vertex(Vertex3D vert, const device InstanceData& instance) {
    float3 p = float3(vert.position);
    float3 n = float3(vert.normal);
    float4x4 m = instance.model;
    WorldVertex world;
    world.position = m[0].xyz * p.x + m[1].xyz * p.y + m[2].xyz * p.z + m[3].xyz;
    float3 normal = instance.normal[0].xyz * n.x + instance.normal[1].xyz * n.y
        + instance.normal[2].xyz * n.z;
    float len = sqrt(dot(normal, normal));
    if (len > 1.0e-12f) {
        normal /= len;
    }
    world.normal = normal;
    return world;
}

struct SurfaceVaryings {
    float4 position [[position]];
    float3 world;
    float3 normal;
    uint material [[flat]];
};

vertex SurfaceVaryings vs_surface(
    const device Vertex3D* vertices [[buffer(0)]],
    const device InstanceData* instances [[buffer(1)]],
    constant ViewData& view [[buffer(2)]],
    uint vid [[vertex_id]],
    uint iid [[instance_id]])
{
    const device InstanceData& instance = instances[iid];
    WorldVertex world = transform_vertex(vertices[vid], instance);
    SurfaceVaryings out;
    out.position = view.view_proj * float4(world.position, 1.0f);
    out.world = world.position;
    out.normal = world.normal;
    out.material = instance.material.x;
    return out;
}

vertex float4 vs_shadow(
    const device Vertex3D* vertices [[buffer(0)]],
    const device InstanceData* instances [[buffer(1)]],
    constant float4x4& view_proj [[buffer(2)]],
    uint vid [[vertex_id]],
    uint iid [[instance_id]])
{
    WorldVertex world = transform_vertex(vertices[vid], instances[iid]);
    return view_proj * float4(world.position, 1.0f);
}

struct LineVaryings {
    float4 position [[position]];
    float4 color [[flat]];
};

vertex LineVaryings vs_line(
    const device LineVertex* vertices [[buffer(3)]],
    uint vid [[vertex_id]])
{
    LineVaryings out;
    out.position = vertices[vid].clip;
    out.color = vertices[vid].color;
    return out;
}

fragment float4 fs_line(LineVaryings in [[stage_in]]) {
    return in.color;
}

// ---------------------------------------------------------------------------
// Shading (`shading.rs`)
// ---------------------------------------------------------------------------

static inline float3 safe_normalize(float3 a) {
    float len = sqrt(dot(a, a));
    return len > 1.0e-12f ? a * (1.0f / len) : float3(0.0f);
}

static inline float linear_to_srgb(float c) {
    return c <= 0.0031308f ? c * 12.92f : 1.055f * pow(c, 1.0f / 2.4f) - 0.055f;
}

// Direction towards a non-ambient light and its distance and cone falloff.
static inline bool incident(
    const device LightData& light,
    float3 world,
    thread float3& l,
    thread float& attenuation)
{
    if (light.kind.x == LIGHT_DIRECTIONAL) {
        l = light.direction_decay.xyz * -1.0f;
        attenuation = 1.0f;
        return true;
    }
    float3 to_light = light.position_range.xyz - world;
    float distance = sqrt(dot(to_light, to_light));
    float range = light.position_range.w;
    if (distance <= 1.0e-6f || distance > range) {
        return false;
    }
    l = to_light * (1.0f / distance);
    // Here range >= distance > 0.
    float remaining = max(1.0f - distance / range, 0.0f);
    attenuation = remaining > 0.0f ? pow(remaining, light.direction_decay.w) : 0.0f;
    if (light.kind.x == LIGHT_SPOT) {
        float cos_angle = -dot(l, light.direction_decay.xyz);
        float inner = light.cone.x;
        float outer = light.cone.y;
        if (cos_angle < outer) {
            return false;
        }
        if (inner > outer) {
            attenuation *= clamp((cos_angle - outer) / (inner - outer), 0.0f, 1.0f);
        }
    }
    return true;
}

// Split-sum environment BRDF approximation (Karis).
static inline float3 env_brdf(float3 f0, float roughness, float n_dot_v) {
    float4 r = float4(
        -roughness + 1.0f,
        roughness * -0.0275f + 0.0425f,
        roughness * -0.572f + 1.04f,
        roughness * 0.022f - 0.04f);
    float a004 = min(r.x * r.x, exp2(-9.28f * n_dot_v)) * r.x + r.y;
    float a = -1.04f * a004 + r.z;
    float b = 1.04f * a004 + r.w;
    return saturate(f0 * a + b);
}

// Cube face (+X -X +Y -Y +Z -Z) of a direction.
static inline uint cube_face(float3 d) {
    float3 m = abs(d);
    if (m.x >= m.y && m.x >= m.z) {
        return d.x < 0.0f ? 1u : 0u;
    }
    if (m.y >= m.z) {
        return d.y < 0.0f ? 3u : 2u;
    }
    return d.z < 0.0f ? 5u : 4u;
}

// Fraction of the light that reaches `world`, filtered over 3x3 texels.
static inline float shadow_factor(
    const device ShadowViewData* views,
    depth2d_array<float, access::read> shadows,
    const device LightData& light,
    float3 world,
    float3 n)
{
    uint first = light.kind.y;
    uint count = light.kind.z;
    if (count == 0u) {
        return 1.0f;
    }
    const device ShadowViewData& base = views[first];
    float distance = 1.0f;
    if (base.axis_kind.w > 0.5f) {
        float3 d = world - base.position_texel.xyz;
        distance = sqrt(dot(d, d));
    }
    float offset = base.position_texel.w * distance * SHADOW_NORMAL_OFFSET_TEXELS;
    float3 p = world + n * offset;
    uint layer = count == 6u ? first + cube_face(p - base.position_texel.xyz) : first;
    const device ShadowViewData& view = views[layer];
    float4x4 m = view.view_proj;
    float4 clip = m[0] * p.x + m[1] * p.y + m[2] * p.z + m[3];
    if (clip.w <= 0.0f) {
        return 1.0f;
    }
    float3 ndc = clip.xyz / clip.w;
    if (abs(ndc.x) > 1.0f || abs(ndc.y) > 1.0f || ndc.z < 0.0f || ndc.z > 1.0f) {
        return 1.0f;
    }
    float size = view.bias.z;
    float tx = (ndc.x * 0.5f + 0.5f) * size - 0.5f;
    float ty = (0.5f - ndc.y * 0.5f) * size - 0.5f;
    int cx = int(floor(tx + 0.5f));
    int cy = int(floor(ty + 0.5f));
    float reference = ndc.z * (1.0f + view.bias.y) + view.bias.x;
    int last = int(size) - 1;
    float lit = 0.0f;
    for (int dy = -1; dy <= 1; dy++) {
        for (int dx = -1; dx <= 1; dx++) {
            uint2 texel = uint2(uint(clamp(cx + dx, 0, last)), uint(clamp(cy + dy, 0, last)));
            if (reference >= shadows.read(texel, layer)) {
                lit += 1.0f;
            }
        }
    }
    return lit / 9.0f;
}

static inline float3 pbr(
    const device ShadowViewData* shadow_views,
    depth2d_array<float, access::read> shadow_maps,
    const device MaterialData& material,
    const device LightData& light,
    float3 albedo,
    float3 world,
    float3 n,
    float3 v)
{
    float metallic = material.params.x;
    float roughness = material.params.y;
    float n_dot_v = max(dot(n, v), 1.0e-4f);
    float3 f0 = DIELECTRIC_F0 + (albedo - DIELECTRIC_F0) * metallic;
    if (light.kind.x == LIGHT_AMBIENT) {
        // A uniform environment: Lambert plus the split-sum approximation of Karis.
        float3 env = env_brdf(f0, roughness, n_dot_v);
        float3 diffuse = albedo * (1.0f - metallic) * (1.0f - env);
        return light.color.xyz * (diffuse + env);
    }
    float3 l;
    float attenuation;
    if (!incident(light, world, l, attenuation)) {
        return float3(0.0f);
    }
    float n_dot_l = dot(n, l);
    if (n_dot_l <= 0.0f || attenuation <= 0.0f) {
        return float3(0.0f);
    }
    float shadow = shadow_factor(shadow_views, shadow_maps, light, world, n);
    if (shadow <= 0.0f) {
        return float3(0.0f);
    }
    float3 h = safe_normalize(v + l);
    float n_dot_h = max(dot(n, h), 0.0f);
    float v_dot_h = max(dot(v, h), 0.0f);
    float a = roughness * roughness;
    float a2 = a * a;
    float denom = n_dot_h * n_dot_h * (a2 - 1.0f) + 1.0f;
    float distribution = a2 / (PI_F * denom * denom);
    float gv = n_dot_l * sqrt(n_dot_v * n_dot_v * (1.0f - a2) + a2);
    float gl = n_dot_v * sqrt(n_dot_l * n_dot_l * (1.0f - a2) + a2);
    float visibility = 0.5f / max(gv + gl, 1.0e-5f);
    float t = 1.0f - v_dot_h;
    float t5 = t * t * t * t * t;
    float3 fresnel = f0 + (1.0f - f0) * t5;
    float3 diffuse = (1.0f - fresnel) * (1.0f - metallic) * albedo / PI_F;
    float3 irradiance = light.color.xyz * attenuation * (PI_F * n_dot_l * shadow);
    return (diffuse + distribution * visibility * fresnel) * irradiance;
}

static inline float3 blinn(
    const device ShadowViewData* shadow_views,
    depth2d_array<float, access::read> shadow_maps,
    const device MaterialData& material,
    const device LightData& light,
    float3 albedo,
    float3 world,
    float3 n,
    float3 v)
{
    if (light.kind.x == LIGHT_AMBIENT) {
        return albedo * material.params.z * light.color.xyz;
    }
    float3 l;
    float attenuation;
    if (!incident(light, world, l, attenuation)) {
        return float3(0.0f);
    }
    float n_dot_l = dot(n, l);
    if (n_dot_l <= 0.0f || attenuation <= 0.0f) {
        return float3(0.0f);
    }
    float shadow = shadow_factor(shadow_views, shadow_maps, light, world, n);
    float3 h = safe_normalize(v + l);
    float highlight = max(dot(n, h), 0.0f);
    // `pow(0, y)` is 0 on the CPU; fast math does not promise it.
    float specular = material.blinn.x * (highlight > 0.0f ? pow(highlight, material.blinn.y) : 0.0f);
    return (albedo * material.params.w * n_dot_l + specular)
        * (light.color.xyz * attenuation * shadow);
}

// A surface point as premultiplied sRGB-encoded RGBA. `normal` is the interpolated
// normal, already flipped for a back face.
static inline float4 shade(
    constant ViewData& view,
    const device LightData* lights,
    const device ShadowViewData* shadow_views,
    depth2d_array<float, access::read> shadow_maps,
    const device MaterialData& material,
    float3 world,
    float3 normal)
{
    float alpha = material.base.w;
    if (material.kind.x == MATERIAL_UNLIT) {
        return float4(material.base.xyz * alpha, alpha);
    }
    float3 albedo = material.base.xyz;
    float3 color = material.emissive.xyz;
    if (view.counts.y == 1u) {
        color += albedo;
    } else {
        float3 n = safe_normalize(normal);
        float3 v = view.forward_ortho.w > 0.5f ? view.forward_ortho.xyz * -1.0f
                                               : safe_normalize(view.camera.xyz - world);
        for (uint i = 0u; i < view.counts.x; i++) {
            const device LightData& light = lights[i];
            color += material.kind.x == MATERIAL_BLINN
                ? blinn(shadow_views, shadow_maps, material, light, albedo, world, n, v)
                : pbr(shadow_views, shadow_maps, material, light, albedo, world, n, v);
        }
    }
    float3 clamped = saturate(color);
    return float4(
        linear_to_srgb(clamped.x) * alpha,
        linear_to_srgb(clamped.y) * alpha,
        linear_to_srgb(clamped.z) * alpha,
        alpha);
}

fragment float4 fs_surface(
    SurfaceVaryings in [[stage_in]],
    bool front [[front_facing]],
    constant ViewData& view [[buffer(0)]],
    const device MaterialData* materials [[buffer(1)]],
    const device LightData* lights [[buffer(2)]],
    const device ShadowViewData* shadow_views [[buffer(3)]],
    depth2d_array<float, access::read> shadow_maps [[texture(0)]])
{
    float3 normal = front ? in.normal : in.normal * -1.0f;
    return shade(view, lights, shadow_views, shadow_maps, materials[in.material], in.world, normal);
}
