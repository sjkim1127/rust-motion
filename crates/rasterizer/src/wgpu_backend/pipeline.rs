pub(crate) const SHADER_COMMON: &str = r#"
struct Globals {
    resolution: vec2<f32>,
};

struct InstanceData {
    // x = shape type, y = gradient stop count
    kind_data: vec4<u32>,
    // Draw and original shape bounds in local pixels.
    bounds: vec4<f32>,
    shape_bounds: vec4<f32>,
    color: vec4<f32>,
    color2: vec4<f32>,
    brightness: vec4<f32>,
    grayscale: vec4<f32>,
    contrast: vec4<f32>,
    saturation: vec4<f32>,
    // x = offset, y = darkness, z = roundness, w = enabled
    vignette: vec4<f32>,
    // x = invert amount
    invert: vec4<f32>,
    // x = hue rotation in degrees
    hue: vec4<f32>,
    // rgb = tint color in sRGB, w = amount
    tint: vec4<f32>,
    // rgb = duotone endpoints in sRGB, w = enabled on primary
    duotone_primary: vec4<f32>,
    duotone_secondary: vec4<f32>,
    // x = contrast, y = saturation, z = inverse gamma, w = enabled
    grading: vec4<f32>,
    // rgb = tint color in sRGB, w = amount
    grading_tint: vec4<f32>,
    clip_rects: array<vec4<f32>, 4>,
    mask_opacity: vec4<f32>,
    mask_kinds: vec4<u32>,
    mask_shapes: array<vec4<f32>, 4>,
    mask_color0: array<vec4<f32>, 4>,
    mask_color1: array<vec4<f32>, 4>,
    mask_color2: array<vec4<f32>, 4>,
    mask_color3: array<vec4<f32>, 4>,
    mask_stop_positions: array<vec4<f32>, 4>,
    mask_stop_counts: vec4<u32>,
    // corner radius, stroke width, angle, legacy inherited opacity slot
    params: vec4<f32>,
    // inherited opacity kept separate from image/text UV coordinates
    opacity: vec4<f32>,
    // x' = dot(transform_x.xyz, vec3(x, y, 1))
    // y' = dot(transform_y.xyz, vec3(x, y, 1))
    transform_x: vec4<f32>,
    transform_y: vec4<f32>,
    stop_positions: array<vec4<f32>, 16>,
    stop_colors: array<vec4<f32>, 16>,
};

@group(0) @binding(0) var<uniform> globals: Globals;
// The frame as it was before the current backdrop-blended draws
// (darken, lighten, overlay, hard/soft light, color dodge/burn, difference,
// exclusion); a 1x1 placeholder otherwise.
@group(0) @binding(1) var backdrop_texture: texture_2d<f32>;
@group(1) @binding(0) var<storage, read> instances: array<InstanceData>;
@group(2) @binding(0) var image_texture: texture_2d<f32>;
@group(2) @binding(1) var image_sampler: sampler;
@group(3) @binding(0) var path_mask_texture: texture_2d<f32>;
@group(3) @binding(1) var path_mask_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) local_position: vec2<f32>,
    @location(1) @interpolate(flat) instance_index: u32,
    @location(2) transformed_position: vec2<f32>,
};

fn to_clip_position(pixel_position: vec2<f32>) -> vec4<f32> {
    let ndc = vec2<f32>(
         pixel_position.x / globals.resolution.x * 2.0 - 1.0,
        -pixel_position.y / globals.resolution.y * 2.0 + 1.0,
    );
    return vec4<f32>(ndc, 0.0, 1.0);
}

@vertex
fn vs_main(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> VertexOutput {
    let ii = iid;
    let x = instances[ii].bounds.x;
    let y = instances[ii].bounds.y;
    let w = instances[ii].bounds.z;
    let h = instances[ii].bounds.w;

    // Avoid dynamically indexing a local array: some native shader backends
    // only permit constant indexes for this expression class.
    var pixel_pos: vec2<f32>;
    switch vid {
        case 0u: { pixel_pos = vec2<f32>(x,     y + h); }
        case 1u: { pixel_pos = vec2<f32>(x + w, y + h); }
        case 2u: { pixel_pos = vec2<f32>(x,     y    ); }
        case 3u: { pixel_pos = vec2<f32>(x,     y    ); }
        case 4u: { pixel_pos = vec2<f32>(x + w, y + h); }
        default: { pixel_pos = vec2<f32>(x + w, y    ); }
    }
    let value = vec3<f32>(pixel_pos, 1.0);
    let transformed = vec2<f32>(
        dot(instances[ii].transform_x.xyz, value),
        dot(instances[ii].transform_y.xyz, value),
    );
    return VertexOutput(to_clip_position(transformed), pixel_pos, iid, transformed);
}

fn srgb_to_linear(channel: f32) -> f32 {
    if channel <= 0.04045 {
        return channel / 12.92;
    }
    return pow((channel + 0.055) / 1.055, 2.4);
}

fn apply_color_filters(color: vec4<f32>, ii: u32) -> vec4<f32> {
    if instances[ii].brightness.x == 1.0
        && instances[ii].grayscale.x == 0.0
        && instances[ii].contrast.x == 1.0
        && instances[ii].saturation.x == 1.0
        && instances[ii].invert.x == 0.0
        && instances[ii].hue.x == 0.0
        && instances[ii].tint.w == 0.0
        && instances[ii].duotone_primary.w == 0.0
        && instances[ii].grading.w == 0.0
    {
        return color;
    }
    // Filter math follows TinySkia's sRGB byte-domain behaviour. All regular
    // GPU inputs (including image/video samples) arrive here in linear light,
    // so convert them to sRGB for the filter operations and convert the
    // result back before storing into the sRGB render target.
    var srgb = vec3<f32>(
        linear_to_srgb(clamp(color.r, 0.0, 1.0)),
        linear_to_srgb(clamp(color.g, 0.0, 1.0)),
        linear_to_srgb(clamp(color.b, 0.0, 1.0)),
    );
    srgb = srgb * instances[ii].brightness.x;
    let luma = dot(srgb, vec3<f32>(0.299, 0.587, 0.114));
    srgb = luma + (srgb - vec3<f32>(luma)) * instances[ii].saturation.x;
    if instances[ii].grayscale.x > 0.0 {
        let gray = dot(srgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        srgb = mix(srgb, vec3<f32>(gray), instances[ii].grayscale.x);
    }
    srgb = (srgb - vec3<f32>(0.5)) * instances[ii].contrast.x + vec3<f32>(0.5);
    srgb = mix(srgb, vec3<f32>(1.0) - srgb, clamp(instances[ii].invert.x, 0.0, 1.0));
    let max_channel = max(srgb.r, max(srgb.g, srgb.b));
    let min_channel = min(srgb.r, min(srgb.g, srgb.b));
    let delta = max_channel - min_channel;
    let value = max_channel;
    let saturation_value = select(0.0, delta / max_channel, max_channel > 0.0);
    var hue_degrees = 0.0;
    if delta > 0.000001 {
        if max_channel == srgb.r {
            hue_degrees = 60.0 * ((srgb.g - srgb.b) / delta);
        } else if max_channel == srgb.g {
            hue_degrees = 60.0 * ((srgb.b - srgb.r) / delta + 2.0);
        } else {
            hue_degrees = 60.0 * ((srgb.r - srgb.g) / delta + 4.0);
        }
    }
    hue_degrees = (hue_degrees + instances[ii].hue.x) % 360.0;
    if hue_degrees < 0.0 {
        hue_degrees = hue_degrees + 360.0;
    }
    let chroma = value * saturation_value;
    let hue_sector = hue_degrees / 60.0;
    let x = chroma * (1.0 - abs((hue_sector % 2.0) - 1.0));
    let match_value = value - chroma;
    var rotated = vec3<f32>(0.0);
    if hue_sector < 1.0 {
        rotated = vec3<f32>(chroma, x, 0.0);
    } else if hue_sector < 2.0 {
        rotated = vec3<f32>(x, chroma, 0.0);
    } else if hue_sector < 3.0 {
        rotated = vec3<f32>(0.0, chroma, x);
    } else if hue_sector < 4.0 {
        rotated = vec3<f32>(0.0, x, chroma);
    } else if hue_sector < 5.0 {
        rotated = vec3<f32>(x, 0.0, chroma);
    } else {
        rotated = vec3<f32>(chroma, 0.0, x);
    }
    srgb = rotated + vec3<f32>(match_value);
    srgb = mix(srgb, instances[ii].tint.rgb, clamp(instances[ii].tint.w, 0.0, 1.0));
    if instances[ii].duotone_primary.w > 0.0 {
        let duo_luma = clamp(dot(srgb, vec3<f32>(0.299, 0.587, 0.114)), 0.0, 1.0);
        srgb = mix(instances[ii].duotone_primary.rgb, instances[ii].duotone_secondary.rgb, duo_luma);
    }
    if instances[ii].grading.w > 0.0 {
        srgb = pow(clamp(srgb, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(instances[ii].grading.z));
        srgb = (srgb - vec3<f32>(0.5)) * instances[ii].grading.x + vec3<f32>(0.5);
        let grading_luma = dot(srgb, vec3<f32>(0.299, 0.587, 0.114));
        srgb = grading_luma + (srgb - vec3<f32>(grading_luma)) * instances[ii].grading.y;
        srgb = mix(srgb, instances[ii].grading_tint.rgb, clamp(instances[ii].grading_tint.w, 0.0, 1.0));
    }
    let linear = vec3<f32>(
        srgb_to_linear(clamp(srgb.r, 0.0, 1.0)),
        srgb_to_linear(clamp(srgb.g, 0.0, 1.0)),
        srgb_to_linear(clamp(srgb.b, 0.0, 1.0)),
    );
    return vec4<f32>(linear, color.a);
}

// A vignette is a layer filter: the CPU backend applies it to the whole
// layer surface, which is frame-sized, so the falloff is measured across the
// frame from the pixel center rather than across each primitive.
fn vignette_factor(frag_position: vec2<f32>, settings: vec4<f32>) -> f32 {
    if settings.w < 0.5 {
        return 1.0;
    }
    let local = clamp(frag_position / max(globals.resolution, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
    let px = 2.0 * abs(local.x - 0.5);
    let py = 2.0 * abs(local.y - 0.5);
    let offset = clamp(settings.x, 0.0, 2.0);
    let darkness = clamp(settings.y, 0.0, 1.0);
    let roundness = clamp(settings.z, 0.0, 1.0);
    let max_diag = (1.0 - roundness) + roundness * sqrt(2.0);
    let span = max(max_diag - offset, 0.00001);
    let d = mix(max(px, py), sqrt(px * px + py * py), roundness);
    let t = clamp((d - offset) / span, 0.0, 1.0);
    let smooth_factor = t * t * (3.0 - 2.0 * t);
    return 1.0 - darkness * smooth_factor;
}

fn apply_srgb_vignette(rgb: vec3<f32>, factor: f32) -> vec3<f32> {
    let srgb = vec3<f32>(
        linear_to_srgb(clamp(rgb.r, 0.0, 1.0)),
        linear_to_srgb(clamp(rgb.g, 0.0, 1.0)),
        linear_to_srgb(clamp(rgb.b, 0.0, 1.0)),
    ) * factor;
    return vec3<f32>(
        srgb_to_linear(clamp(srgb.r, 0.0, 1.0)),
        srgb_to_linear(clamp(srgb.g, 0.0, 1.0)),
        srgb_to_linear(clamp(srgb.b, 0.0, 1.0)),
    );
}

fn blend_hard_light_channel(cb: f32, cs: f32) -> f32 {
    if cs <= 0.5 {
        return 2.0 * cb * cs;
    }
    return 1.0 - 2.0 * (1.0 - cb) * (1.0 - cs);
}

fn blend_color_dodge_channel(cb: f32, cs: f32) -> f32 {
    if cb <= 0.0 {
        return 0.0;
    }
    if cs >= 1.0 {
        return 1.0;
    }
    return min(1.0, cb / (1.0 - cs));
}

fn blend_color_burn_channel(cb: f32, cs: f32) -> f32 {
    if cb >= 1.0 {
        return 1.0;
    }
    if cs <= 0.0 {
        return 0.0;
    }
    return 1.0 - min(1.0, (1.0 - cb) / cs);
}

// W3C Compositing Level 1 Soft Light (matches tiny-skia / Skia).
fn blend_soft_light_channel(cb: f32, cs: f32) -> f32 {
    if cs <= 0.5 {
        return cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb);
    }
    var d: f32;
    if cb <= 0.25 {
        d = ((16.0 * cb - 12.0) * cb + 4.0) * cb;
    } else {
        d = sqrt(cb);
    }
    return cb + (2.0 * cs - 1.0) * (d - cb);
}

fn blend_vivid_light_channel(cb: f32, cs: f32) -> f32 {
    if cs <= 0.0 {
        return 0.0;
    }
    if cs >= 1.0 {
        return 1.0;
    }
    if cs <= 0.5 {
        return blend_color_burn_channel(cb, 2.0 * cs);
    }
    return blend_color_dodge_channel(cb, 2.0 * (cs - 0.5));
}

fn blend_hard_mix_channel(cb: f32, cs: f32) -> f32 {
    let edge = 0.0001;
    var v = 0.0;
    if cs <= 0.5 {
        if cb >= 1.0 - edge {
            v = 1.0;
        } else if cs <= 0.0 {
            v = 0.0;
        } else {
            v = 1.0 - min(1.0, (1.0 - cb) / (2.0 * cs));
        }
    } else if cb <= edge {
        v = 0.0;
    } else if cs >= 1.0 {
        v = 1.0;
    } else {
        v = min(1.0, cb / (2.0 * (1.0 - cs)));
    }
    return select(0.0, 1.0, v >= 0.5 - 0.000001);
}

fn blend_pin_light_channel(cb: f32, cs: f32) -> f32 {
    if cs <= 0.5 {
        return min(cb, 2.0 * cs);
    }
    return max(cb, 2.0 * cs - 1.0);
}

fn blend_divide_channel(cb: f32, cs: f32) -> f32 {
    if cs <= 0.0 {
        return select(1.0, 0.0, cb <= 0.0);
    }
    return min(1.0, cb / cs);
}

fn blend_lum(c: vec3<f32>) -> f32 {
    return 0.3 * c.r + 0.59 * c.g + 0.11 * c.b;
}

fn blend_clip_color(c: vec3<f32>) -> vec3<f32> {
    let l = blend_lum(c);
    let n = min(c.r, min(c.g, c.b));
    let x = max(c.r, max(c.g, c.b));
    var out = c;
    if n < 0.0 {
        let d = l - n;
        if l > 0.0 && d > 0.0 {
            out = vec3<f32>(l) + (out - vec3<f32>(l)) * (l / d);
        } else {
            out = vec3<f32>(l);
        }
    }
    if x > 1.0 {
        let d = x - l;
        if l < 1.0 && d > 0.0 {
            out = vec3<f32>(l) + (out - vec3<f32>(l)) * ((1.0 - l) / d);
        } else {
            out = vec3<f32>(l);
        }
    }
    return out;
}

fn blend_set_lum(c: vec3<f32>, l: f32) -> vec3<f32> {
    let d = l - blend_lum(c);
    return blend_clip_color(c + vec3<f32>(d));
}

fn blend_sat(c: vec3<f32>) -> f32 {
    return max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
}

fn blend_set_sat(c: vec3<f32>, s: f32) -> vec3<f32> {
    let cmin = min(c.r, min(c.g, c.b));
    let cmax = max(c.r, max(c.g, c.b));
    if cmax <= cmin {
        return vec3<f32>(0.0);
    }
    let scale = s / (cmax - cmin);
    // Preserve exact channel ordering by scaling each relative to min.
    return (c - vec3<f32>(cmin)) * scale;
}

fn apply_separable_blend(mode: u32, dst_rgb: vec3<f32>, src_rgb: vec3<f32>) -> vec3<f32> {
    switch mode {
        case 1u: { return dst_rgb * src_rgb; } // Multiply
        case 2u: { return dst_rgb + src_rgb - dst_rgb * src_rgb; } // Screen
        case 3u: { return min(dst_rgb, src_rgb); } // Darken
        case 4u: { return max(dst_rgb, src_rgb); } // Lighten
        case 5u: {
            // Overlay = HardLight(src, dst)
            return vec3<f32>(
                blend_hard_light_channel(src_rgb.r, dst_rgb.r),
                blend_hard_light_channel(src_rgb.g, dst_rgb.g),
                blend_hard_light_channel(src_rgb.b, dst_rgb.b),
            );
        }
        case 6u: {
            // HardLight
            return vec3<f32>(
                blend_hard_light_channel(dst_rgb.r, src_rgb.r),
                blend_hard_light_channel(dst_rgb.g, src_rgb.g),
                blend_hard_light_channel(dst_rgb.b, src_rgb.b),
            );
        }
        case 7u: {
            // ColorDodge
            return vec3<f32>(
                blend_color_dodge_channel(dst_rgb.r, src_rgb.r),
                blend_color_dodge_channel(dst_rgb.g, src_rgb.g),
                blend_color_dodge_channel(dst_rgb.b, src_rgb.b),
            );
        }
        case 8u: {
            // ColorBurn
            return vec3<f32>(
                blend_color_burn_channel(dst_rgb.r, src_rgb.r),
                blend_color_burn_channel(dst_rgb.g, src_rgb.g),
                blend_color_burn_channel(dst_rgb.b, src_rgb.b),
            );
        }
        case 9u: {
            // SoftLight
            return vec3<f32>(
                blend_soft_light_channel(dst_rgb.r, src_rgb.r),
                blend_soft_light_channel(dst_rgb.g, src_rgb.g),
                blend_soft_light_channel(dst_rgb.b, src_rgb.b),
            );
        }
        case 10u: { return abs(dst_rgb - src_rgb); } // Difference
        case 11u: { return dst_rgb + src_rgb - 2.0 * dst_rgb * src_rgb; } // Exclusion
        case 12u: { return max(dst_rgb + src_rgb - vec3<f32>(1.0), vec3<f32>(0.0)); } // LinearBurn
        case 13u: { return min(dst_rgb + src_rgb, vec3<f32>(1.0)); } // LinearDodge (Add)
        case 14u: {
            return vec3<f32>(
                blend_vivid_light_channel(dst_rgb.r, src_rgb.r),
                blend_vivid_light_channel(dst_rgb.g, src_rgb.g),
                blend_vivid_light_channel(dst_rgb.b, src_rgb.b),
            );
        }
        case 15u: { return clamp(dst_rgb + 2.0 * src_rgb - vec3<f32>(1.0), vec3<f32>(0.0), vec3<f32>(1.0)); } // LinearLight
        case 16u: {
            return vec3<f32>(
                blend_pin_light_channel(dst_rgb.r, src_rgb.r),
                blend_pin_light_channel(dst_rgb.g, src_rgb.g),
                blend_pin_light_channel(dst_rgb.b, src_rgb.b),
            );
        }
        case 17u: {
            return vec3<f32>(
                blend_hard_mix_channel(dst_rgb.r, src_rgb.r),
                blend_hard_mix_channel(dst_rgb.g, src_rgb.g),
                blend_hard_mix_channel(dst_rgb.b, src_rgb.b),
            );
        }
        case 18u: { return max(dst_rgb - src_rgb, vec3<f32>(0.0)); } // Subtract
        case 19u: {
            return vec3<f32>(
                blend_divide_channel(dst_rgb.r, src_rgb.r),
                blend_divide_channel(dst_rgb.g, src_rgb.g),
                blend_divide_channel(dst_rgb.b, src_rgb.b),
            );
        }
        case 20u: { return select(dst_rgb, src_rgb, blend_lum(src_rgb) < blend_lum(dst_rgb)); } // DarkerColor
        case 21u: { return select(dst_rgb, src_rgb, blend_lum(src_rgb) > blend_lum(dst_rgb)); } // LighterColor
        case 22u: { return blend_set_lum(blend_set_sat(src_rgb, blend_sat(dst_rgb)), blend_lum(dst_rgb)); } // Hue
        case 23u: { return blend_set_lum(blend_set_sat(dst_rgb, blend_sat(src_rgb)), blend_lum(dst_rgb)); } // Saturation
        case 24u: { return blend_set_lum(src_rgb, blend_lum(dst_rgb)); } // Color
        case 25u: { return blend_set_lum(dst_rgb, blend_lum(src_rgb)); } // Luminosity
        default: { return src_rgb; }
    }
}

fn composited_color(rgb: vec3<f32>, alpha: f32, ii: u32, frag_position: vec2<f32>) -> vec4<f32> {
    var output_rgb = rgb;
    // A frame containing fixed-function blend operations must keep every
    // source and destination in the same sRGB domain. The regular renderer
    // remains linear-light for compatibility with its existing path.
    // Image/video/Lottie samples are already stored as normalized sRGB
    // texels; analytic colors are stored in linear space.
    var output_is_srgb = false;
    if (instances[ii].kind_data.w & 2u) != 0u && instances[ii].kind_data.x != 5u {
        output_rgb = vec3<f32>(
            linear_to_srgb(clamp(rgb.r, 0.0, 1.0)),
            linear_to_srgb(clamp(rgb.g, 0.0, 1.0)),
            linear_to_srgb(clamp(rgb.b, 0.0, 1.0)),
        );
        output_is_srgb = true;
    }
    // Backdrop-blended modes 1 (Multiply) and 3..=25 (all standard W3C/PSD
    // separable and non-separable blend modes) read a copy of the destination
    // taken before the draw and return the blended result for premultiplied
    // source-over:
    //   Sc * (1 - Da) + Sa * Da * B(Cd, Cs).
    // Fixed-function Multiply (src=Dst, dst=OneMinusSrcAlpha) drops the
    // Sc * (1 - Da) term whenever the destination is transparent or translucent.
    if instances[ii].kind_data.z == 1u
        || (instances[ii].kind_data.z >= 3u && instances[ii].kind_data.z <= 25u)
    {
        let dst = textureLoad(backdrop_texture, vec2<i32>(frag_position), 0);
        var dst_rgb = vec3<f32>(0.0);
        if dst.a > 0.0 {
            dst_rgb = clamp(dst.rgb / dst.a, vec3<f32>(0.0), vec3<f32>(1.0));
        }
        let src_rgb = clamp(output_rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        let blended = apply_separable_blend(instances[ii].kind_data.z, dst_rgb, src_rgb);
        return vec4<f32>(src_rgb * alpha * (1.0 - dst.a) + blended * alpha * dst.a, alpha);
    }
    // Multiply/Screen blend factors require premultiplied source RGB.
    if instances[ii].kind_data.z != 0u {
        return vec4<f32>(output_rgb * alpha, alpha);
    }
    if !output_is_srgb {
        output_rgb = vec3<f32>(
            linear_to_srgb(clamp(output_rgb.r, 0.0, 1.0)),
            linear_to_srgb(clamp(output_rgb.g, 0.0, 1.0)),
            linear_to_srgb(clamp(output_rgb.b, 0.0, 1.0)),
        );
    }
    return vec4<f32>(output_rgb, alpha);
}

fn mask_coverage(position: vec2<f32>, ii: u32) -> f32 {
    var coverage = 0.0;
    var has_mask = false;
    var has_regular_mask = false;
    var clip_coverage = 1.0;
    let rect0 = instances[ii].clip_rects[0];
    let rect1 = instances[ii].clip_rects[1];
    let rect2 = instances[ii].clip_rects[2];
    let rect3 = instances[ii].clip_rects[3];
    let opacity0 = instances[ii].mask_opacity[0];
    let opacity1 = instances[ii].mask_opacity[1];
    let opacity2 = instances[ii].mask_opacity[2];
    let opacity3 = instances[ii].mask_opacity[3];
    if opacity0 >= 0.0 { has_mask = true; let value = mask_shape_coverage(position, rect0, instances[ii].mask_shapes[0], instances[ii].mask_kinds.x, opacity0, instances[ii].mask_color0[0], instances[ii].mask_color1[0], instances[ii].mask_color2[0], instances[ii].mask_color3[0], instances[ii].mask_stop_positions[0], instances[ii].mask_stop_counts.x); if instances[ii].mask_kinds.x == 6u { clip_coverage *= value; } else { has_regular_mask = true; coverage = 1.0 - (1.0 - coverage) * (1.0 - value); } }
    if opacity1 >= 0.0 { has_mask = true; let value = mask_shape_coverage(position, rect1, instances[ii].mask_shapes[1], instances[ii].mask_kinds.y, opacity1, instances[ii].mask_color0[1], instances[ii].mask_color1[1], instances[ii].mask_color2[1], instances[ii].mask_color3[1], instances[ii].mask_stop_positions[1], instances[ii].mask_stop_counts.y); if instances[ii].mask_kinds.y == 6u { clip_coverage *= value; } else { has_regular_mask = true; coverage = 1.0 - (1.0 - coverage) * (1.0 - value); } }
    if opacity2 >= 0.0 { has_mask = true; let value = mask_shape_coverage(position, rect2, instances[ii].mask_shapes[2], instances[ii].mask_kinds.z, opacity2, instances[ii].mask_color0[2], instances[ii].mask_color1[2], instances[ii].mask_color2[2], instances[ii].mask_color3[2], instances[ii].mask_stop_positions[2], instances[ii].mask_stop_counts.z); if instances[ii].mask_kinds.z == 6u { clip_coverage *= value; } else { has_regular_mask = true; coverage = 1.0 - (1.0 - coverage) * (1.0 - value); } }
    if opacity3 >= 0.0 { has_mask = true; let value = mask_shape_coverage(position, rect3, instances[ii].mask_shapes[3], instances[ii].mask_kinds.w, opacity3, instances[ii].mask_color0[3], instances[ii].mask_color1[3], instances[ii].mask_color2[3], instances[ii].mask_color3[3], instances[ii].mask_stop_positions[3], instances[ii].mask_stop_counts.w); if instances[ii].mask_kinds.w == 6u { clip_coverage *= value; } else { has_regular_mask = true; coverage = 1.0 - (1.0 - coverage) * (1.0 - value); } }
    if has_mask {
        var effective_coverage = coverage;
        if !has_regular_mask { effective_coverage = 1.0; }
        var result = effective_coverage * clip_coverage;
        if (instances[ii].kind_data.w & 1u) == 1u {
            let uv = position / globals.resolution;
            result *= textureSample(path_mask_texture, path_mask_sampler, uv).r;
        }
        return result;
    }
    if (instances[ii].kind_data.w & 1u) == 1u {
        let uv = position / globals.resolution;
        return textureSample(path_mask_texture, path_mask_sampler, uv).r;
    }
    return 1.0;
}

fn mask_shape_coverage(position: vec2<f32>, rect: vec4<f32>, shape: vec4<f32>, kind: u32, opacity: f32, color0: vec4<f32>, color1: vec4<f32>, color2: vec4<f32>, color3: vec4<f32>, positions: vec4<f32>, stop_count: u32) -> f32 {
    var inside = position.x >= rect.x && position.y >= rect.y &&
        position.x < rect.x + rect.z && position.y < rect.y + rect.w;
    if kind == 1u {
        let delta = position - shape.xy;
        inside = dot(delta, delta) < shape.z * shape.z;
    }
    if kind == 4u {
        let delta = position - shape.xy;
        inside = dot(delta, delta) < shape.z * shape.z;
    }
    if kind == 5u {
        let half_size = rect.zw * 0.5;
        let radius = min(shape.x, min(half_size.x, half_size.y));
        let delta = abs(position - (rect.xy + half_size)) -
            (half_size - vec2<f32>(radius, radius));
        let distance = length(max(delta, vec2<f32>(0.0))) +
            min(max(delta.x, delta.y), 0.0) - radius;
        inside = distance <= 0.0;
    }
    var shape_opacity = opacity;
    if kind == 2u || kind == 3u || kind == 4u {
        let direction = shape.zw - shape.xy;
        var t = clamp(dot(position - shape.xy, direction) / max(dot(direction, direction), 0.000001), 0.0, 1.0);
        if kind == 4u {
            t = clamp(length(position - shape.xy) / max(shape.z, 0.000001), 0.0, 1.0);
        }
        var color = color0;
        if stop_count >= 2u {
            if t <= positions.y {
                color = mix(color0, color1, clamp((t - positions.x) / max(positions.y - positions.x, 0.000001), 0.0, 1.0));
            } else if stop_count == 2u {
                color = color1;
            } else if t <= positions.z {
                color = mix(color1, color2, clamp((t - positions.y) / max(positions.z - positions.y, 0.000001), 0.0, 1.0));
            } else if stop_count == 3u {
                color = color2;
            } else if t <= positions.w {
                color = mix(color2, color3, clamp((t - positions.z) / max(positions.w - positions.z, 0.000001), 0.0, 1.0));
            } else {
                color = color3;
            }
        }
        shape_opacity = color.a;
        if kind == 3u {
            shape_opacity = dot(color.rgb, vec3<f32>(0.2126, 0.7152, 0.0722)) * color.a;
        }
    }
    if inside {
        return clamp(shape_opacity, 0.0, 1.0);
    }
    return 0.0;
}

fn linear_to_srgb(channel: f32) -> f32 {
    if channel <= 0.0031308 {
        return channel * 12.92;
    }
    return 1.055 * pow(channel, 1.0 / 2.4) - 0.055;
}
"#;

pub(crate) const SHADER_ANALYTIC_ENTRY: &str = r#"
// Stop colors are stored in linear light, but the CPU reference (and CSS)
// interpolate gradients between the sRGB values the author wrote. Mixing in
// linear light makes mid-gradient colors visibly brighter, so mix in sRGB and
// convert back.
fn mix_gradient_stops(a: vec4<f32>, b: vec4<f32>, amount: f32) -> vec4<f32> {
    let a_srgb = vec3<f32>(linear_to_srgb(a.r), linear_to_srgb(a.g), linear_to_srgb(a.b));
    let b_srgb = vec3<f32>(linear_to_srgb(b.r), linear_to_srgb(b.g), linear_to_srgb(b.b));
    let mixed = mix(a_srgb, b_srgb, amount);
    return vec4<f32>(
        srgb_to_linear(mixed.r),
        srgb_to_linear(mixed.g),
        srgb_to_linear(mixed.b),
        mix(a.a, b.a, amount),
    );
}

fn gradient_color(instance_idx: u32, t: f32) -> vec4<f32> {
    let count = max(instances[instance_idx].kind_data.y, 1u);
    if t <= instances[instance_idx].stop_positions[0].x {
        return instances[instance_idx].stop_colors[0];
    }

    var previous_position = instances[instance_idx].stop_positions[0].x;
    var previous_color = instances[instance_idx].stop_colors[0];
    for (var index = 1u; index < 16u; index = index + 1u) {
        if index >= count {
            break;
        }
        let next_position = instances[instance_idx].stop_positions[index].x;
        let next_color = instances[instance_idx].stop_colors[index];
        if t <= next_position {
            let span = max(next_position - previous_position, 0.000001);
            let amount = clamp((t - previous_position) / span, 0.0, 1.0);
            return mix_gradient_stops(previous_color, next_color, amount);
        }
        previous_position = next_position;
        previous_color = next_color;
    }
    return previous_color;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let ii = in.instance_index;
    let mask_coverage_value = mask_coverage(in.transformed_position, ii);
    if mask_coverage_value <= 0.0 {
        discard;
    }
    let shape_type = instances[ii].kind_data.x;
    let shape = instances[ii].shape_bounds;
    var col = instances[ii].color;
    var coverage = 1.0;

    if shape_type == 0u {
        let half = shape.zw * 0.5;
        let center = shape.xy + half;
        let corner_r = clamp(instances[ii].params.x, 0.0, min(half.x, half.y));
        let stroke_width = instances[ii].params.y;
        let p = in.local_position - center;
        let q = abs(p) - half + vec2<f32>(corner_r);
        let distance = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - corner_r;
        if corner_r <= 0.0 && stroke_width <= 0.0 {
            // TinySkia's plain axis-aligned rectangles have hard edges. The
            // analytic SDF smoothing is reserved for rounded/stroked shapes;
            // applying it to opaque fills creates an avoidable CPU/GPU fringe.
            coverage = 1.0;
        } else {
            coverage = 1.0 - smoothstep(-0.75, 0.75, distance);
        }
        if stroke_width > 0.0 {
            let stroke_coverage = 1.0 - smoothstep(
                stroke_width * 0.5 - 0.75,
                stroke_width * 0.5 + 0.75,
                abs(distance),
            );
            col = mix(col, instances[ii].color2, stroke_coverage);
            coverage = max(coverage, stroke_coverage);
        }

    } else if shape_type == 1u {
        let center = shape.xy + shape.zw * 0.5;
        let radius = min(shape.z, shape.w) * 0.5;
        let distance = length(in.local_position - center) - radius;
        coverage = 1.0 - smoothstep(-0.75, 0.75, distance);
        let stroke_width = instances[ii].params.y;
        if stroke_width > 0.0 {
            let stroke_coverage = 1.0 - smoothstep(
                stroke_width * 0.5 - 0.75,
                stroke_width * 0.5 + 0.75,
                abs(distance),
            );
            col = mix(col, instances[ii].color2, stroke_coverage);
            coverage = max(coverage, stroke_coverage);
        }

    } else if shape_type == 2u {
        let angle_rad = instances[ii].params.z * 3.14159265 / 180.0;
        let dir = vec2<f32>(sin(angle_rad), cos(angle_rad));
        let center = shape.xy + shape.zw * 0.5;
        let half_diagonal = length(shape.zw) * 0.5;
        let t = dot(in.local_position - center, dir) / max(half_diagonal * 2.0, 0.000001) + 0.5;
        col = gradient_color(in.instance_index, clamp(t, 0.0, 1.0));

    } else if shape_type == 3u {
        let center = shape.xy + shape.zw * 0.5;
        let radius = max(shape.z * 0.5, 0.000001);
        let distance = length(in.local_position - center);
        let t = clamp(distance / radius, 0.0, 1.0);
        col = gradient_color(in.instance_index, t);
        // The gradient fills a disc, not its bounding square.
        coverage = 1.0 - smoothstep(-0.75, 0.75, distance - radius);
    }

    col = apply_color_filters(col, ii);
    let vignette = vignette_factor(in.position.xy, instances[ii].vignette);
    let alpha = col.a * instances[ii].opacity.x * coverage * mask_coverage_value;
    return composited_color(apply_srgb_vignette(col.rgb, vignette), alpha, ii, in.position.xy);
}
"#;

pub(crate) const SHADER_MESH_ENTRY: &str = r#"
struct MeshVertexInput {
    @location(0) position: vec2<f32>,
};

@vertex
fn vs_mesh(
    vertex: MeshVertexInput,
    @builtin(instance_index) iid: u32,
) -> VertexOutput {
    let ii = iid;
    let value = vec3<f32>(vertex.position, 1.0);
    let transformed = vec2<f32>(
        dot(instances[ii].transform_x.xyz, value),
        dot(instances[ii].transform_y.xyz, value),
    );
    return VertexOutput(to_clip_position(transformed), vertex.position, iid, transformed);
}

@fragment
fn fs_solid(in: VertexOutput) -> @location(0) vec4<f32> {
    let ii = in.instance_index;
    let mask_coverage_value = mask_coverage(in.transformed_position, ii);
    if mask_coverage_value <= 0.0 {
        discard;
    }
    let color = apply_color_filters(instances[ii].color, ii);
    let vignette = vignette_factor(in.position.xy, instances[ii].vignette);
    let alpha = color.a * instances[ii].opacity.x * mask_coverage_value;
    return composited_color(apply_srgb_vignette(color.rgb, vignette), alpha, ii, in.position.xy);
}
"#;

pub(crate) const SHADER_IMAGE_ENTRY: &str = r#"
@fragment
fn fs_image(in: VertexOutput) -> @location(0) vec4<f32> {
    let ii = in.instance_index;
    let mask_coverage_value = mask_coverage(in.transformed_position, ii);
    if mask_coverage_value <= 0.0 {
        discard;
    }
    let bounds = instances[ii].shape_bounds;
    let local = (in.local_position - bounds.xy) / max(bounds.zw, vec2<f32>(0.000001));
    let uv = mix(instances[ii].params.xy, instances[ii].params.zw, clamp(local, vec2<f32>(0.0), vec2<f32>(1.0)));
    let sampled = textureSample(image_texture, image_sampler, uv);
    let sampled_linear = vec3<f32>(
        srgb_to_linear(sampled.r),
        srgb_to_linear(sampled.g),
        srgb_to_linear(sampled.b),
    );
    let color = apply_color_filters(vec4<f32>(sampled_linear, instances[ii].color.a), ii);
    let vignette = vignette_factor(in.position.xy, instances[ii].vignette);
    let alpha = sampled.a * instances[ii].color.a * instances[ii].opacity.x * mask_coverage_value;
    return composited_color(apply_srgb_vignette(color.rgb, vignette), alpha, ii, in.position.xy);
}

@fragment
fn fs_premultiplied_image(in: VertexOutput) -> @location(0) vec4<f32> {
    let ii = in.instance_index;
    let bounds = instances[ii].shape_bounds;
    let local = (in.local_position - bounds.xy) / max(bounds.zw, vec2<f32>(0.000001));
    let uv = mix(instances[ii].params.xy, instances[ii].params.zw, clamp(local, vec2<f32>(0.0), vec2<f32>(1.0)));
    let sampled = textureSample(image_texture, image_sampler, uv);
    let op = instances[ii].color.a * instances[ii].opacity.x;
    return sampled * op;
}

@fragment
fn fs_premultiplied_blend(in: VertexOutput) -> @location(0) vec4<f32> {
    let ii = in.instance_index;
    let bounds = instances[ii].shape_bounds;
    let local = (in.local_position - bounds.xy) / max(bounds.zw, vec2<f32>(0.000001));
    let uv = mix(instances[ii].params.xy, instances[ii].params.zw, clamp(local, vec2<f32>(0.0), vec2<f32>(1.0)));
    let sampled = textureSample(image_texture, image_sampler, uv);
    let op = instances[ii].color.a * instances[ii].opacity.x;
    let src = sampled * op;
    let sa = clamp(src.a, 0.0, 1.0);
    if sa <= 0.0 {
        return vec4<f32>(0.0);
    }
    let src_rgb = clamp(src.rgb / sa, vec3<f32>(0.0), vec3<f32>(1.0));
    let dst = textureLoad(backdrop_texture, vec2<i32>(in.position.xy), 0);
    let da = clamp(dst.a, 0.0, 1.0);
    var dst_rgb = vec3<f32>(0.0);
    if da > 0.0 {
        dst_rgb = clamp(dst.rgb / da, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    let blended = apply_separable_blend(instances[ii].kind_data.z, dst_rgb, src_rgb);
    // Combined with hardware PREMULTIPLIED_ALPHA_BLENDING:
    //   out.rgb = frag.rgb + dst.rgb * (1 - sa)
    //           = src_rgb * sa * (1 - da) + blended * sa * da + dst_rgb * da * (1 - sa)
    //   out.a   = sa + da * (1 - sa)
    return vec4<f32>(src_rgb * sa * (1.0 - da) + blended * sa * da, sa);
}
"#;

pub(crate) const SHADER_TEXT_ENTRY: &str = r#"
@fragment
fn fs_text(in: VertexOutput) -> @location(0) vec4<f32> {
    let ii = in.instance_index;
    let mask_coverage_value = mask_coverage(in.transformed_position, ii);
    if mask_coverage_value <= 0.0 {
        discard;
    }
    let bounds = instances[ii].shape_bounds;
    let local = (in.local_position - bounds.xy) / max(bounds.zw, vec2<f32>(0.000001));
    let uv = mix(instances[ii].params.xy, instances[ii].params.zw, clamp(local, vec2<f32>(0.0), vec2<f32>(1.0)));
    let coverage = textureSample(image_texture, image_sampler, uv).r;
    let color = apply_color_filters(instances[ii].color, ii);
    let vignette = vignette_factor(in.position.xy, instances[ii].vignette);
    let alpha = coverage * color.a * instances[ii].opacity.x * mask_coverage_value;
    return composited_color(apply_srgb_vignette(color.rgb, vignette), alpha, ii, in.position.xy);
}
"#;

// ────────────────────────────────────────────────────────────────────────────
// GPU State
// ────────────────────────────────────────────────────────────────────────────

pub(crate) fn shader_opacity_supported(source: &str) -> bool {
    crate::render_ir::shader_inline_opacity_supported(source)
}

pub(crate) fn shader_source_with_opacity(source: &str, opacity: f32) -> String {
    if opacity >= 1.0 || !shader_opacity_supported(source) {
        return source.to_owned();
    }
    let Some(return_start) = source.rfind("return ") else {
        return source.to_owned();
    };
    let expression_start = return_start + "return ".len();
    let Some(semicolon_offset) = source[expression_start..].find(';') else {
        return source.to_owned();
    };
    let semicolon = expression_start + semicolon_offset;
    let expression = &source[expression_start..semicolon];
    format!(
        "{}let rust_motion_color = {}; return vec4<f32>(rust_motion_color.rgb, rust_motion_color.a * {:.9});{}",
        &source[..return_start],
        expression,
        opacity,
        &source[semicolon + 1..]
    )
}
