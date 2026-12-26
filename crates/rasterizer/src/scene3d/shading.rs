//! The reference shading model of `Scene3D`.
//!
//! The CPU rasterizer evaluates these functions; the GPU shaders mirror them line by line.
//! A change here needs the same change there, and the parity tests check it.
//!
//! Colours are lit in linear light and written sRGB encoded, clamped to `[0, 1]` without
//! tone mapping. A light of intensity `1` facing a white matte surface gives the surface
//! its own colour.

use super::frame::{
    LightData, MaterialData, Scene3DFrame, ShadowViewData, LIGHT_AMBIENT, LIGHT_DIRECTIONAL,
    LIGHT_SPOT, MATERIAL_BLINN, MATERIAL_UNLIT,
};
use std::f32::consts::PI;
use std::sync::OnceLock;

/// Reflectance of dielectrics at normal incidence.
pub(crate) const DIELECTRIC_F0: f32 = 0.04;
/// Smallest roughness, which keeps highlights finite.
pub(crate) const MIN_ROUGHNESS: f32 = 0.045;
/// Shadow receivers move this many shadow-map texels along their normal.
pub(crate) const SHADOW_NORMAL_OFFSET_TEXELS: f32 = 1.5;

/// Depth texels of the shadow maps.
pub(crate) trait ShadowDepth {
    fn load(&self, layer: u32, x: u32, y: u32) -> f32;

    /// Counts lit texels in the 3×3 neighbourhood centred at `(cx, cy)`.
    fn count_lit_3x3(&self, layer: u32, cx: i32, cy: i32, last: i32, reference: f32) -> u32 {
        let mut lit = 0u32;
        for dy in -1..=1 {
            let y = (cy + dy).clamp(0, last) as u32;
            for dx in -1..=1 {
                let x = (cx + dx).clamp(0, last) as u32;
                lit += u32::from(reference >= self.load(layer, x, y));
            }
        }
        lit
    }
}

type Rgb = [f32; 3];
type V3 = [f32; 3];

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn normalize(a: V3) -> V3 {
    let length = dot(a, a).sqrt();
    if length > 1.0e-12 {
        scale(a, 1.0 / length)
    } else {
        [0.0; 3]
    }
}

fn xyz(v: [f32; 4]) -> V3 {
    [v[0], v[1], v[2]]
}

pub(crate) fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub(crate) fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

struct SrgbLut {
    /// `thresh[b]` is the smallest `f32` in `[0, 1]` whose quantized sRGB byte is `>= b`.
    thresh: [f32; 256],
    /// Approximate byte indexed by `(c.sqrt() * 255.0) as usize`.
    guess: [u8; 256],
}

fn srgb_quantize_ref(c: f32) -> u8 {
    (linear_to_srgb(c.clamp(0.0, 1.0)).clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn srgb_lut() -> &'static SrgbLut {
    static LUT: OnceLock<SrgbLut> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut thresh = [0.0f32; 256];
        let max_bits = 1.0f32.to_bits();
        for (b, slot) in thresh.iter_mut().enumerate().skip(1) {
            let target = b as u8;
            let mut lo = 0u32;
            let mut hi = max_bits;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if srgb_quantize_ref(f32::from_bits(mid)) >= target {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            *slot = f32::from_bits(lo);
        }
        let mut guess = [0u8; 256];
        for (i, slot) in guess.iter_mut().enumerate() {
            let s = i as f32 / 255.0;
            *slot = srgb_quantize_ref(s * s);
        }
        SrgbLut { thresh, guess }
    })
}

/// Bit-exact equivalent of `(linear_to_srgb(c.clamp(0.0, 1.0)).clamp(0.0, 1.0) * 255.0 + 0.5) as u8`.
#[inline]
pub(crate) fn linear_to_srgb_u8(c: f32) -> u8 {
    if c.is_nan() || c <= 0.0 {
        return 0;
    }
    if c >= 1.0 {
        return 255;
    }
    let lut = srgb_lut();
    let idx = (c.sqrt() * 255.0) as usize;
    let mut b = usize::from(lut.guess[idx.min(255)]);
    while b < 255 && c >= lut.thresh[b + 1] {
        b += 1;
    }
    while b > 0 && c < lut.thresh[b] {
        b -= 1;
    }
    b as u8
}

/// Shade a surface point, returning linear RGB and alpha in `[0, 1]` (or sRGB for unlit).
#[inline]
fn shade_linear<S: ShadowDepth>(
    frame: &Scene3DFrame,
    shadows: &S,
    material: &MaterialData,
    world: V3,
    normal: V3,
) -> (Rgb, f32) {
    let albedo = xyz(material.base);
    let mut color = xyz(material.emissive);
    if frame.view.counts[1] == 1 {
        for i in 0..3 {
            color[i] += albedo[i];
        }
    } else {
        let n = normalize(normal);
        let v = if frame.view.forward_ortho[3] > 0.5 {
            scale(xyz(frame.view.forward_ortho), -1.0)
        } else {
            normalize(sub(xyz(frame.view.camera), world))
        };
        for light in &frame.lights {
            let contribution = if material.kind[0] == MATERIAL_BLINN {
                blinn(frame, shadows, material, light, albedo, world, n, v)
            } else {
                pbr(frame, shadows, material, light, albedo, world, n, v)
            };
            for i in 0..3 {
                color[i] += contribution[i];
            }
        }
    }
    (color, material.base[3])
}

/// Shade a surface point, as premultiplied sRGB-encoded RGBA in `[0, 1]`.
///
/// `normal` is the interpolated normal, already flipped for a back face.
pub(crate) fn shade<S: ShadowDepth>(
    frame: &Scene3DFrame,
    shadows: &S,
    material: &MaterialData,
    world: V3,
    normal: V3,
) -> [f32; 4] {
    let alpha = material.base[3];
    if material.kind[0] == MATERIAL_UNLIT {
        let c = xyz(material.base);
        return [c[0] * alpha, c[1] * alpha, c[2] * alpha, alpha];
    }
    let (color, alpha) = shade_linear(frame, shadows, material, world, normal);
    let mut out = [0.0, 0.0, 0.0, alpha];
    for i in 0..3 {
        out[i] = linear_to_srgb(color[i].clamp(0.0, 1.0)) * alpha;
    }
    out
}

/// Shade an opaque surface point directly to quantized sRGB RGBA8.
///
/// Bit-exact with `shade(...).map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)`.
#[inline]
pub(crate) fn shade_rgba8<S: ShadowDepth>(
    frame: &Scene3DFrame,
    shadows: &S,
    material: &MaterialData,
    world: V3,
    normal: V3,
) -> [u8; 4] {
    let alpha = material.base[3];
    if material.kind[0] == MATERIAL_UNLIT {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let c = xyz(material.base);
        return [q(c[0] * alpha), q(c[1] * alpha), q(c[2] * alpha), q(alpha)];
    }
    if alpha == 1.0 {
        let (color, _) = shade_linear(frame, shadows, material, world, normal);
        return [
            linear_to_srgb_u8(color[0]),
            linear_to_srgb_u8(color[1]),
            linear_to_srgb_u8(color[2]),
            255,
        ];
    }
    let (color, alpha) = shade_linear(frame, shadows, material, world, normal);
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    [
        q(linear_to_srgb(color[0].clamp(0.0, 1.0)) * alpha),
        q(linear_to_srgb(color[1].clamp(0.0, 1.0)) * alpha),
        q(linear_to_srgb(color[2].clamp(0.0, 1.0)) * alpha),
        q(alpha),
    ]
}

fn pbr<S: ShadowDepth>(
    frame: &Scene3DFrame,
    shadows: &S,
    material: &MaterialData,
    light: &LightData,
    albedo: Rgb,
    world: V3,
    n: V3,
    v: V3,
) -> Rgb {
    let metallic = material.params[0];
    let roughness = material.params[1];
    let n_dot_v = dot(n, v).max(1.0e-4);
    let f0 = albedo.map(|a| DIELECTRIC_F0 + (a - DIELECTRIC_F0) * metallic);
    let mut out = [0.0; 3];
    if light.kind[0] == LIGHT_AMBIENT {
        // A uniform environment: Lambert plus the split-sum approximation of Karis.
        let env = env_brdf(f0, roughness, n_dot_v);
        for i in 0..3 {
            let diffuse = albedo[i] * (1.0 - metallic) * (1.0 - env[i]);
            out[i] = light.color[i] * (diffuse + env[i]);
        }
        return out;
    }
    let Some((l, attenuation, distance)) = incident(light, world) else {
        return out;
    };
    let n_dot_l = dot(n, l);
    if n_dot_l <= 0.0 || attenuation <= 0.0 {
        return out;
    }
    let shadow = shadow_factor(frame, shadows, light, world, n, distance);
    if shadow <= 0.0 {
        return out;
    }
    let h = normalize([v[0] + l[0], v[1] + l[1], v[2] + l[2]]);
    let n_dot_h = dot(n, h).max(0.0);
    let v_dot_h = dot(v, h).max(0.0);
    let a = roughness * roughness;
    let a2 = a * a;
    let denom = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    let distribution = a2 / (PI * denom * denom);
    let gv = n_dot_l * (n_dot_v * n_dot_v * (1.0 - a2) + a2).sqrt();
    let gl = n_dot_v * (n_dot_l * n_dot_l * (1.0 - a2) + a2).sqrt();
    let visibility = 0.5 / (gv + gl).max(1.0e-5);
    let t = 1.0 - v_dot_h;
    let t5 = t * t * t * t * t;
    for i in 0..3 {
        let fresnel = f0[i] + (1.0 - f0[i]) * t5;
        let diffuse = (1.0 - fresnel) * (1.0 - metallic) * albedo[i] / PI;
        let irradiance = light.color[i] * attenuation * (PI * n_dot_l * shadow);
        out[i] = (diffuse + distribution * visibility * fresnel) * irradiance;
    }
    out
}

fn blinn<S: ShadowDepth>(
    frame: &Scene3DFrame,
    shadows: &S,
    material: &MaterialData,
    light: &LightData,
    albedo: Rgb,
    world: V3,
    n: V3,
    v: V3,
) -> Rgb {
    let mut out = [0.0; 3];
    if light.kind[0] == LIGHT_AMBIENT {
        for i in 0..3 {
            out[i] = albedo[i] * material.params[2] * light.color[i];
        }
        return out;
    }
    let Some((l, attenuation, distance)) = incident(light, world) else {
        return out;
    };
    let n_dot_l = dot(n, l);
    if n_dot_l <= 0.0 || attenuation <= 0.0 {
        return out;
    }
    let shadow = shadow_factor(frame, shadows, light, world, n, distance);
    let h = normalize([v[0] + l[0], v[1] + l[1], v[2] + l[2]]);
    let specular = material.blinn[0] * dot(n, h).max(0.0).powf(material.blinn[1]);
    for i in 0..3 {
        out[i] = (albedo[i] * material.params[3] * n_dot_l + specular)
            * (light.color[i] * attenuation * shadow);
    }
    out
}

/// Direction towards a non-ambient light, its distance/cone falloff, and its distance
/// (unused for directional lights).
#[inline]
fn incident(light: &LightData, world: V3) -> Option<(V3, f32, f32)> {
    if light.kind[0] == LIGHT_DIRECTIONAL {
        return Some((scale(xyz(light.direction_decay), -1.0), 1.0, 1.0));
    }
    let to_light = sub(xyz(light.position_range), world);
    let distance = dot(to_light, to_light).sqrt();
    let range = light.position_range[3];
    if distance <= 1.0e-6 || distance > range {
        return None;
    }
    let l = scale(to_light, 1.0 / distance);
    // Here range ≥ distance > 0.
    let remaining = (1.0 - distance / range).max(0.0);
    let decay = light.direction_decay[3];
    let mut attenuation = if remaining > 0.0 {
        if decay == 2.0 {
            remaining * remaining
        } else if decay == 1.0 {
            remaining
        } else if decay == 0.0 {
            1.0
        } else {
            remaining.powf(decay)
        }
    } else {
        0.0
    };
    if light.kind[0] == LIGHT_SPOT {
        let cos_angle = -dot(l, xyz(light.direction_decay));
        let (inner, outer) = (light.cone[0], light.cone[1]);
        if cos_angle < outer {
            return None;
        }
        if inner > outer {
            attenuation *= ((cos_angle - outer) / (inner - outer)).clamp(0.0, 1.0);
        }
    }
    Some((l, attenuation, distance))
}

/// Split-sum environment BRDF approximation (Karis, "Physically Based Shading on Mobile").
#[inline]
fn env_brdf(f0: Rgb, roughness: f32, n_dot_v: f32) -> Rgb {
    let r = [
        -roughness + 1.0,
        roughness * -0.0275 + 0.0425,
        roughness * -0.572 + 1.04,
        roughness * 0.022 - 0.04,
    ];
    let r0_sq = r[0] * r[0];
    let exp_arg = -9.28 * n_dot_v;
    let term = if r0_sq == 0.0 || exp_arg >= r0_sq.log2() {
        r0_sq
    } else {
        r0_sq.min(exp_arg.exp2())
    };
    let a004 = term * r[0] + r[1];
    let a = -1.04 * a004 + r[2];
    let b = 1.04 * a004 + r[3];
    f0.map(|f| (f * a + b).clamp(0.0, 1.0))
}

/// Cube face (`+X −X +Y −Y +Z −Z`) of a direction.
fn cube_face(d: V3) -> u32 {
    let [x, y, z] = d.map(f32::abs);
    if x >= y && x >= z {
        u32::from(d[0] < 0.0)
    } else if y >= z {
        2 + u32::from(d[1] < 0.0)
    } else {
        4 + u32::from(d[2] < 0.0)
    }
}

/// Fraction of the light that reaches `world`, filtered over 3×3 texels.
fn shadow_factor<S: ShadowDepth>(
    frame: &Scene3DFrame,
    shadows: &S,
    light: &LightData,
    world: V3,
    n: V3,
    light_distance: f32,
) -> f32 {
    let (first, count) = (light.kind[1], light.kind[2]);
    if count == 0 {
        return 1.0;
    }
    let base: &ShadowViewData = &frame.shadow_views[first as usize];
    let distance = if base.axis_kind[3] > 0.5 {
        light_distance
    } else {
        1.0
    };
    let offset = base.position_texel[3] * distance * SHADOW_NORMAL_OFFSET_TEXELS;
    let p = [
        world[0] + n[0] * offset,
        world[1] + n[1] * offset,
        world[2] + n[2] * offset,
    ];
    let layer = if count == 6 {
        first + cube_face(sub(p, xyz(base.position_texel)))
    } else {
        first
    };
    let view = &frame.shadow_views[layer as usize];
    let m = &view.view_proj;
    let mut clip = [0.0; 4];
    for i in 0..4 {
        clip[i] = m[0][i] * p[0] + m[1][i] * p[1] + m[2][i] * p[2] + m[3][i];
    }
    if clip[3] <= 0.0 {
        return 1.0;
    }
    let ndc = [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]];
    if ndc[0].abs() > 1.0 || ndc[1].abs() > 1.0 || ndc[2] < 0.0 || ndc[2] > 1.0 {
        return 1.0;
    }
    let size = view.bias[2];
    let tx = (ndc[0] * 0.5 + 0.5) * size - 0.5;
    let ty = (0.5 - ndc[1] * 0.5) * size - 0.5;
    let (cx, cy) = ((tx + 0.5).floor() as i32, (ty + 0.5).floor() as i32);
    let reference = ndc[2] * (1.0 + view.bias[1]) + view.bias[0];
    let last = size as i32 - 1;
    let lit = shadows.count_lit_3x3(layer, cx, cy, last, reference);
    lit as f32 / 9.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_round_trips_every_byte() {
        for byte in 0..=255u32 {
            let c = byte as f32 / 255.0;
            let back = linear_to_srgb(srgb_to_linear(c));
            assert_eq!((back * 255.0).round() as u32, byte);
        }
    }

    #[test]
    fn cube_faces_follow_the_major_axis() {
        let directions = [
            [1.0, 0.0, 0.0],
            [-1.0, 0.5, 0.0],
            [0.0, 2.0, 1.0],
            [0.0, -2.0, 1.0],
            [0.0, 0.0, 1.0],
            [0.5, 0.0, -1.0],
        ];
        for (face, d) in directions.into_iter().enumerate() {
            assert_eq!(cube_face(d), face as u32, "{d:?}");
        }
    }

    #[test]
    fn linear_to_srgb_u8_matches_reference_at_every_threshold_and_edge() {
        let lut = srgb_lut();
        for b in 1..=255u8 {
            let t = lut.thresh[b as usize];
            assert_eq!(srgb_quantize_ref(t), b, "at threshold {b}");
            assert!(
                srgb_quantize_ref(f32::from_bits(t.to_bits() - 1)) < b,
                "below threshold {b}"
            );
            assert_eq!(linear_to_srgb_u8(t), b);
            assert_eq!(
                linear_to_srgb_u8(f32::from_bits(t.to_bits() - 1)),
                srgb_quantize_ref(f32::from_bits(t.to_bits() - 1))
            );
        }
        for c in [
            f32::NAN,
            f32::NEG_INFINITY,
            -1.0,
            -0.0,
            0.0,
            0.003_130_8,
            0.5,
            1.0,
            2.0,
            f32::INFINITY,
        ] {
            assert_eq!(linear_to_srgb_u8(c), srgb_quantize_ref(c), "edge {c}");
        }
        for i in 0..=100_000u32 {
            let c = i as f32 / 100_000.0;
            assert_eq!(linear_to_srgb_u8(c), srgb_quantize_ref(c), "sample {c}");
        }
    }

    #[test]
    fn fast_decay_matches_powf() {
        for i in 1..=10_000u32 {
            let x = i as f32 / 10_000.0;
            // `x * x` is correctly rounded IEEE-754; some libm `powf` implementations
            // (e.g. glibc x86_64 at x = 0.0001) differ from it by 1 ULP.
            assert!(
                (x * x).to_bits().abs_diff(x.powf(2.0).to_bits()) <= 1,
                "x={x}: {} vs {}",
                (x * x).to_bits(),
                x.powf(2.0).to_bits()
            );
            assert_eq!(x.to_bits(), x.powf(1.0).to_bits(), "x={x}");
            assert_eq!(1.0f32.to_bits(), x.powf(0.0).to_bits(), "x={x}");
        }
    }
}
