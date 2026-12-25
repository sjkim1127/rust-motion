//! Exposure, soft bloom, Khronos PBR Neutral tone mapping (keeps candy colours saturated),
//! sRGB encoding with fixed-pattern dither, and PNG output.

use crate::math::{v3, V3};
use crate::rng::unit;
use std::path::Path;

pub struct Grade {
    pub exposure: f32,
    pub bloom: f32,
    pub vignette: f32,
    pub saturation: f32,
}

/// Khronos PBR Neutral tone mapper.
///
/// Ported to Rust from `PBR_Neutral/pbrNeutral.glsl` in
/// <https://github.com/KhronosGroup/ToneMapping>.
/// Copyright 2024 The Khronos Group, Inc. Licensed under the Apache License, Version 2.0
/// (<http://www.apache.org/licenses/LICENSE-2.0>); a copy is in the repository's `LICENSE` file.
/// Changed from the original: translated from GLSL, with the desaturation constant written inline.
fn neutral(mut c: V3) -> V3 {
    let start = 0.8 - 0.04;
    let x = c.x.min(c.y).min(c.z);
    let offset = if x < 0.08 { x - 6.25 * x * x } else { 0.04 };
    c = c - V3::splat(offset);
    let peak = c.max_comp();
    if peak < start {
        return c;
    }
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    c *= new_peak / peak;
    let g = 1.0 - 1.0 / (0.15 * (peak - new_peak) + 1.0);
    c.lerp(V3::splat(new_peak), g)
}

fn blur(src: &[V3], w: usize, h: usize, sigma: f32) -> Vec<V3> {
    let r = (sigma * 2.5) as isize;
    let k: Vec<f32> = (-r..=r)
        .map(|i| libm::expf(-((i * i) as f32) / (2.0 * sigma * sigma)))
        .collect();
    let norm: f32 = k.iter().sum();
    let pass = |src: &[V3], dx: isize, dy: isize| {
        let mut out = vec![V3::ZERO; w * h];
        for y in 0..h as isize {
            for x in 0..w as isize {
                let mut s = V3::ZERO;
                for i in -r..=r {
                    let px = (x + i * dx).clamp(0, w as isize - 1);
                    let py = (y + i * dy).clamp(0, h as isize - 1);
                    s += src[(py * w as isize + px) as usize] * k[(i + r) as usize];
                }
                out[(y * w as isize + x) as usize] = s / norm;
            }
        }
        out
    };
    pass(&pass(src, 1, 0), 0, 1)
}

pub fn develop(img: &[V3], w: usize, h: usize, g: &Grade) -> Vec<u8> {
    let exposed: Vec<V3> = img.iter().map(|&c| c * g.exposure).collect();
    let bright: Vec<V3> = exposed
        .iter()
        .map(|&c| {
            let l = c.lum();
            if l > 1.1 {
                c * (((l - 1.1) / l).min(1.0) * (4.0 / l.max(4.0)))
            } else {
                V3::ZERO
            }
        })
        .collect();
    let glow = blur(&bright, w, h, w as f32 * 0.006);
    let mut out = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let mut c = exposed[i] + glow[i] * g.bloom;
            let dx = (x as f32 + 0.5) / w as f32 - 0.5;
            let dy = (y as f32 + 0.5) / h as f32 - 0.5;
            c *= 1.0 - g.vignette * (dx * dx + dy * dy) * 2.0;
            c = neutral(c);
            let l = c.lum();
            c = V3::splat(l).lerp(c, g.saturation);
            let enc = |v: f32| {
                let v = v.clamp(0.0, 1.0);
                if v <= 0.003_130_8 {
                    v * 12.92
                } else {
                    1.055 * libm::powf(v, 1.0 / 2.4) - 0.055
                }
            };
            let d = v3(
                unit(11, i as u32) - unit(12, i as u32),
                unit(13, i as u32) - unit(14, i as u32),
                unit(15, i as u32) - unit(16, i as u32),
            );
            for (v, n) in [(c.x, d.x), (c.y, d.y), (c.z, d.z)] {
                out.push((enc(v) * 255.0 + 0.5 + n * 0.7).clamp(0.0, 255.0) as u8);
            }
        }
    }
    out
}

pub fn write_png(
    path: &Path,
    rgb: &[u8],
    w: usize,
    h: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(rgb)?;
    Ok(())
}
