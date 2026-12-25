//! Resolve, glare, tone map and PNG output.

use crate::math::{v3, V3};
use std::path::Path;

struct Image {
    w: usize,
    h: usize,
    px: Vec<V3>,
}

impl Image {
    fn half(&self) -> Image {
        let (w, h) = ((self.w / 2).max(1), (self.h / 2).max(1));
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let at = |dx: usize, dy: usize| {
                    self.px[(2 * y + dy).min(self.h - 1) * self.w + (2 * x + dx).min(self.w - 1)]
                };
                px.push((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1)) * 0.25);
            }
        }
        Image { w, h, px }
    }

    fn blur(&self) -> Image {
        const K: [f32; 5] = [0.0625, 0.25, 0.375, 0.25, 0.0625];
        let pass = |src: &[V3], horizontal: bool| {
            let mut out = vec![V3::ZERO; self.w * self.h];
            for y in 0..self.h {
                for x in 0..self.w {
                    let mut s = V3::ZERO;
                    for (k, wk) in K.iter().enumerate() {
                        let o = k as isize - 2;
                        let (sx, sy) = if horizontal {
                            ((x as isize + o).clamp(0, self.w as isize - 1) as usize, y)
                        } else {
                            (x, (y as isize + o).clamp(0, self.h as isize - 1) as usize)
                        };
                        s = s + src[sy * self.w + sx] * *wk;
                    }
                    out[y * self.w + x] = s;
                }
            }
            out
        };
        let px = pass(&pass(&self.px, true), false);
        Image {
            w: self.w,
            h: self.h,
            px,
        }
    }

    fn sample(&self, u: f32, v: f32) -> V3 {
        let x = (u * self.w as f32 - 0.5).clamp(0.0, (self.w - 1) as f32);
        let y = (v * self.h as f32 - 0.5).clamp(0.0, (self.h - 1) as f32);
        let (x0, y0) = (x as usize, y as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let a = self.px[y0 * self.w + x0] * (1.0 - fx) + self.px[y0 * self.w + x1] * fx;
        let b = self.px[y1 * self.w + x0] * (1.0 - fx) + self.px[y1 * self.w + x1] * fx;
        a * (1.0 - fy) + b * fy
    }
}

/// Variance-guided edge-avoiding a-trous filter on albedo-demodulated light.
///
/// Own implementation of published ideas: the a-trous wavelet filter of Dammertz et al. (2010),
/// with variance guidance and albedo demodulation as in SVGF (Schied et al. 2017).
pub fn denoise(accum: &mut [[f32; 4]], width: usize, height: usize) {
    let n = width * height;
    let lum = |c: V3| c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722;
    let mut albedo = Vec::with_capacity(n);
    let mut normal = Vec::with_capacity(n);
    let mut depth = Vec::with_capacity(n);
    let mut cur: Vec<(V3, f32)> = Vec::with_capacity(n);
    for i in 0..n {
        let [a, b, c] = [accum[i * 3], accum[i * 3 + 1], accum[i * 3 + 2]];
        let s = 1.0 / a[3].max(1.0);
        let col = v3(a[0], a[1], a[2]) * s;
        let alb = v3(b[0], b[1], b[2]) * s + v3(0.04, 0.04, 0.04);
        let var = (c[3] * s - lum(col) * lum(col)).max(0.0) * s;
        let scale = lum(alb).max(0.05);
        albedo.push(alb);
        normal.push(v3(c[0], c[1], c[2]).norm());
        depth.push(b[3] * s);
        cur.push((
            v3(col.x / alb.x, col.y / alb.y, col.z / alb.z),
            var / (scale * scale),
        ));
    }
    const K: [f32; 5] = [0.0625, 0.25, 0.375, 0.25, 0.0625];
    let threads = std::thread::available_parallelism().map_or(8, |t| t.get());
    for level in 0..4 {
        let step = 1isize << level;
        let mut next = cur.clone();
        let rows = height.div_ceil(threads);
        std::thread::scope(|scope| {
            for (chunk_index, chunk) in next.chunks_mut(rows * width).enumerate() {
                let (cur, normal, depth) = (&cur, &normal, &depth);
                scope.spawn(move || {
                    for (j, out) in chunk.iter_mut().enumerate() {
                        let i = chunk_index * rows * width + j;
                        let (x, y) = ((i % width) as isize, (i / width) as isize);
                        let clampi = |x: isize, y: isize| {
                            y.clamp(0, height as isize - 1) as usize * width
                                + x.clamp(0, width as isize - 1) as usize
                        };
                        // 3x3 average keeps a single lucky sample from trusting itself
                        let mut var = 0.0;
                        for dy in -1..=1 {
                            for dx in -1..=1 {
                                var += cur[clampi(x + dx, y + dy)].1 / 9.0;
                            }
                        }
                        let l0 = lum(cur[i].0);
                        let sigma = 2.5 * var.sqrt() + 1e-3;
                        let (mut sum, mut sv, mut sw) = (V3::ZERO, 0.0, 0.0);
                        for (ky, wy) in K.iter().enumerate() {
                            for (kx, wx) in K.iter().enumerate() {
                                let q = clampi(
                                    x + (kx as isize - 2) * step,
                                    y + (ky as isize - 2) * step,
                                );
                                let wn = normal[i].dot(normal[q]).max(0.0).powi(32);
                                let wn = if normal[i].len() < 0.5 { 1.0 } else { wn };
                                let wz = (-(depth[i] - depth[q]).abs()
                                    / (0.01 * depth[i] * step as f32 + 1e-3))
                                    .exp();
                                let wl = (-(l0 - lum(cur[q].0)).abs() / sigma).exp();
                                let w = wx * wy * if q == i { 1.0 } else { wn * wz * wl };
                                sum = sum + cur[q].0 * w;
                                sv += cur[q].1 * w * w;
                                sw += w;
                            }
                        }
                        *out = (sum * (1.0 / sw), sv / (sw * sw));
                    }
                });
            }
        });
        cur = next;
    }
    for i in 0..n {
        let (c, a) = (cur[i].0, albedo[i]);
        accum[i * 3] = [c.x * a.x, c.y * a.y, c.z * a.z, 1.0];
    }
}

/// Khronos PBR Neutral: keeps candy hues where filmic curves would shift them.
///
/// Rust port of `PBR_Neutral/pbrNeutral.glsl` from KhronosGroup/ToneMapping.
/// Copyright 2024 The Khronos Group, Inc. Licensed under the Apache License, Version 2.0
/// (<http://www.apache.org/licenses/LICENSE-2.0>); a copy is in the repository's `LICENSE` file.
/// Changed from the original: translated from GLSL.
fn neutral(mut c: V3) -> V3 {
    let start = 0.8 - 0.04;
    let desat = 0.15;
    let x = c.x.min(c.y).min(c.z);
    let offset = if x < 0.08 { x - 6.25 * x * x } else { 0.04 };
    c = c - v3(offset, offset, offset);
    let peak = c.x.max(c.y).max(c.z);
    if peak < start {
        return c;
    }
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    c = c * (new_peak / peak);
    let g = 1.0 - 1.0 / (desat * (peak - new_peak) + 1.0);
    c * (1.0 - g) + v3(new_peak, new_peak, new_peak) * g
}

/// sRGB transfer function (IEC 61966-2-1).
fn srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

pub fn write_png(
    path: &Path,
    accum: &[[f32; 4]],
    width: u32,
    height: u32,
    exposure: f32,
    bloom: f32,
) -> std::io::Result<()> {
    let (w, h) = (width as usize, height as usize);
    let hdr = Image {
        w,
        h,
        px: (0..w * h)
            .map(|i| {
                let a = accum[i * 3];
                v3(a[0], a[1], a[2]) * (exposure / a[3].max(1.0))
            })
            .collect(),
    };

    // glare: average of a small blurred pyramid
    let mut levels: Vec<Image> = Vec::new();
    let mut cur = hdr.half();
    for _ in 0..5 {
        cur = cur.blur();
        let next = cur.half();
        levels.push(cur);
        cur = next;
    }
    let weight = 1.0 / levels.len() as f32;

    let mut bytes = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32;
            let v = (y as f32 + 0.5) / h as f32;
            let mut glow = V3::ZERO;
            for l in &levels {
                glow = glow + l.sample(u, v) * weight;
            }
            let mut c = hdr.px[y * w + x] * (1.0 - bloom) + glow * bloom;
            let dx = u - 0.5;
            let dy = v - 0.48;
            c = c * (1.0 - 0.32 * (dx * dx + dy * dy));
            let c = neutral(c);
            // ordered, position-only dither so output does not depend on any clock
            // (interleaved gradient noise, J. Jimenez, SIGGRAPH 2014)
            let n = (52.982_918 * (0.067_110_56 * x as f32 + 0.005_837_15 * y as f32).fract())
                .fract()
                - 0.5;
            for channel in [c.x, c.y, c.z] {
                bytes.push((srgb(channel) * 255.0 + 0.5 + n).clamp(0.0, 255.0) as u8);
            }
        }
    }
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, width, height);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = enc.write_header().map_err(std::io::Error::other)?;
    writer
        .write_image_data(&bytes)
        .map_err(std::io::Error::other)?;
    writer.finish().map_err(std::io::Error::other)?;
    Ok(())
}
