//! HDR post-processing on the CPU: bloom, star glints, tone curve, dither, PNG.

use std::path::Path;

pub struct Look {
    pub exposure: f32,
    pub bloom_threshold: f32,
    pub bloom_strength: f32,
    /// Object whose brightest highlight receives the large star.
    pub hero_glint_id: Option<u32>,
    pub hero_glint_size: f32,
    pub extra_glints: usize,
    pub vignette: f32,
}

type Rgb = [f32; 3];

#[derive(Clone)]
struct Image {
    w: usize,
    h: usize,
    px: Vec<Rgb>,
}

impl Image {
    fn new(w: usize, h: usize) -> Self {
        Image {
            w,
            h,
            px: vec![[0.0; 3]; w * h],
        }
    }

    fn get(&self, x: isize, y: isize) -> Rgb {
        let x = x.clamp(0, self.w as isize - 1) as usize;
        let y = y.clamp(0, self.h as isize - 1) as usize;
        self.px[y * self.w + x]
    }

    fn bilinear(&self, x: f32, y: f32) -> Rgb {
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (x0, y0) = (x0 as isize, y0 as isize);
        let mut out = [0.0; 3];
        for (dx, dy, w) in [
            (0, 0, (1.0 - fx) * (1.0 - fy)),
            (1, 0, fx * (1.0 - fy)),
            (0, 1, (1.0 - fx) * fy),
            (1, 1, fx * fy),
        ] {
            let p = self.get(x0 + dx, y0 + dy);
            for c in 0..3 {
                out[c] += p[c] * w;
            }
        }
        out
    }
}

/// Average of the colour matching fit over the sampled band, inverted.
///
/// The fit is by Wyman, Sloan and Shirley (2013); see `lobe` in `common.wgsl`.
pub fn spectral_normalization() -> [f32; 4] {
    fn lobe(x: f32, mu: f32, s1: f32, s2: f32) -> f32 {
        let s = if x < mu { s1 } else { s2 };
        let t = (x - mu) / s;
        (-0.5 * t * t).exp()
    }
    let mut sum = [0.0_f32; 3];
    let steps = 640;
    for i in 0..steps {
        let l = 385.0 + 320.0 * (i as f32 + 0.5) / steps as f32;
        let x = 1.056 * lobe(l, 599.8, 37.9, 31.0) + 0.362 * lobe(l, 442.0, 16.0, 26.7)
            - 0.065 * lobe(l, 501.1, 20.4, 26.2);
        let y = 0.821 * lobe(l, 568.8, 46.9, 40.5) + 0.286 * lobe(l, 530.9, 16.3, 31.1);
        let z = 1.217 * lobe(l, 437.0, 11.8, 36.0) + 0.681 * lobe(l, 459.0, 26.0, 13.8);
        sum[0] += 3.2406 * x - 1.5372 * y - 0.4986 * z;
        sum[1] += -0.9689 * x + 1.8758 * y + 0.0415 * z;
        sum[2] += 0.0557 * x - 0.2040 * y + 1.0570 * z;
    }
    let n = steps as f32;
    [n / sum[0], n / sum[1], n / sum[2], 0.0]
}

fn luminance(c: Rgb) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

fn downsample(src: &Image) -> Image {
    let mut out = Image::new((src.w / 2).max(1), (src.h / 2).max(1));
    for y in 0..out.h {
        for x in 0..out.w {
            let cx = x as f32 * 2.0 + 0.5;
            let cy = y as f32 * 2.0 + 0.5;
            let mut acc = [0.0; 3];
            for (dx, dy, w) in [
                (0.0, 0.0, 0.5),
                (-1.0, -1.0, 0.125),
                (1.0, -1.0, 0.125),
                (-1.0, 1.0, 0.125),
                (1.0, 1.0, 0.125),
            ] {
                let p = src.bilinear(cx + dx, cy + dy);
                for c in 0..3 {
                    acc[c] += p[c] * w;
                }
            }
            out.px[y * out.w + x] = acc;
        }
    }
    out
}

fn bloom(src: &Image, threshold: f32) -> Image {
    let mut bright = src.clone();
    for p in &mut bright.px {
        let l = luminance(*p).max(1e-5);
        let k = (l - threshold).max(0.0) / l;
        for c in p.iter_mut() {
            *c = (*c * k).clamp(0.0, 12.0);
        }
    }
    let mut levels = vec![downsample(&bright)];
    for _ in 0..6 {
        let next = downsample(levels.last().expect("level"));
        levels.push(next);
    }
    let weights = [0.30, 0.24, 0.18, 0.13, 0.09, 0.06, 0.05];
    let mut out = Image::new(src.w, src.h);
    for (level, weight) in levels.iter().zip(weights) {
        let sx = level.w as f32 / src.w as f32;
        let sy = level.h as f32 / src.h as f32;
        let r = 0.75;
        for y in 0..out.h {
            for x in 0..out.w {
                let cx = (x as f32 + 0.5) * sx - 0.5;
                let cy = (y as f32 + 0.5) * sy - 0.5;
                let mut acc = [0.0; 3];
                for (dx, dy) in [(-r, -r), (r, -r), (-r, r), (r, r)] {
                    let p = level.bilinear(cx + dx, cy + dy);
                    for c in 0..3 {
                        acc[c] += p[c] * 0.25;
                    }
                }
                let o = &mut out.px[y * out.w + x];
                for c in 0..3 {
                    o[c] += acc[c] * weight;
                }
            }
        }
    }
    out
}

/// Brightest 5x5 neighbourhoods, kept apart from each other.
fn peaks(
    img: &Image,
    allowed: &dyn Fn(usize) -> bool,
    count: usize,
    apart: f32,
    avoid: &[(usize, usize, f32)],
) -> Vec<(usize, usize, f32)> {
    let mut scored = Vec::new();
    for y in 3..img.h - 3 {
        for x in 3..img.w - 3 {
            if !allowed(y * img.w + x) {
                continue;
            }
            let mut l = 0.0;
            for dy in -2..=2 {
                for dx in -2..=2 {
                    l += luminance(img.get(x as isize + dx, y as isize + dy)).min(8.0);
                }
            }
            scored.push((x, y, l / 25.0));
        }
    }
    scored.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.1.cmp(&b.1)).then(a.0.cmp(&b.0)));
    let mut out: Vec<(usize, usize, f32)> = Vec::new();
    for cand in scored {
        if out.len() == count {
            break;
        }
        let far = |p: &(usize, usize, f32)| {
            let dx = p.0 as f32 - cand.0 as f32;
            let dy = p.1 as f32 - cand.1 as f32;
            (dx * dx + dy * dy).sqrt() > apart
        };
        if out.iter().all(far) && avoid.iter().all(far) {
            out.push(cand);
        }
    }
    out
}

fn star(img: &mut Image, cx: usize, cy: usize, size: f32, strength: f32) {
    let unit = img.w as f32 / 1080.0 * size;
    let reach = (330.0 * unit) as isize;
    let rays: [(f32, f32, f32); 4] = [
        (8.0, 120.0, 1.0),
        (98.0, 92.0, 0.85),
        (53.0, 52.0, 0.50),
        (143.0, 60.0, 0.50),
    ];
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let x = cx as isize + dx;
            let y = cy as isize + dy;
            if x < 0 || y < 0 || x >= img.w as isize || y >= img.h as isize {
                continue;
            }
            let (fx, fy) = (dx as f32, dy as f32);
            let r = (fx * fx + fy * fy).sqrt();
            let mut glow =
                3.2 * (-(r / (6.0 * unit)).powi(2)).exp() + 0.34 * (-r / (28.0 * unit)).exp();
            for (deg, len, amp) in rays {
                let (s, c) = deg.to_radians().sin_cos();
                let along = (fx * c + fy * s).abs();
                let across = (-fx * s + fy * c).abs();
                let width = 1.7 * unit * (1.0 - (along / (len * unit * 2.4)).min(0.82));
                glow += amp
                    * 1.3
                    * (-(across / width).powi(2)).exp()
                    * (-along / (len * unit * 0.55)).exp();
            }
            let fade = (1.0 - r / reach as f32).max(0.0);
            let hue = [
                1.0,
                0.93 + 0.07 * (r / (40.0 * unit)).cos(),
                0.95 + 0.05 * (r / (23.0 * unit)).sin(),
            ];
            let p = &mut img.px[y as usize * img.w + x as usize];
            for c in 0..3 {
                p[c] += glow * fade * strength * hue[c];
            }
        }
    }
}

// Highlight compression adapted from the Khronos PBR Neutral tone mapper,
// PBR_Neutral/pbrNeutral.glsl in https://github.com/KhronosGroup/ToneMapping
// Copyright 2024 The Khronos Group, Inc. SPDX-License-Identifier: Apache-2.0
// Modified: ported to Rust, and the black-level offset removed so that the
// near-black backdrop survives.
fn tone(c: Rgb) -> Rgb {
    let start = 0.76;
    let peak = c[0].max(c[1]).max(c[2]);
    if peak < start {
        return c;
    }
    let d = 1.0 - start;
    let new_peak = 1.0 - d * d / (peak + d - start);
    let g = 1.0 - 1.0 / (0.15 * (peak - new_peak) + 1.0);
    c.map(|v| v * (new_peak / peak) * (1.0 - g) + new_peak * g)
}

fn srgb(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

// The same PCG hash as `pcg_hash` in `common.wgsl`.
fn hash(v: u32) -> u32 {
    let s = v.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let w = ((s >> ((s >> 28) + 4)) ^ s).wrapping_mul(277_803_737);
    (w >> 22) ^ w
}

pub fn finish(data: &[[f32; 4]], width: u32, height: u32, spp: u32, look: &Look) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut img = Image::new(w, h);
    for (out, src) in img.px.iter_mut().zip(data) {
        for c in 0..3 {
            let v = src[c] / spp as f32 * look.exposure;
            out[c] = if v.is_finite() { v.max(0.0) } else { 0.0 };
        }
    }
    let halo = bloom(&img, look.bloom_threshold);
    let scale = w as f32 / 1080.0;

    // The large star goes on the brightest point well inside the upper part of
    // the chosen object's silhouette.
    let mut hero = Vec::new();
    if let Some(id) = look.hero_glint_id {
        let is_object = |i: usize| data[i][3] as u32 == id;
        let rows: Vec<usize> = (0..w * h)
            .filter(|&i| is_object(i))
            .map(|i| i / w)
            .collect();
        if let (Some(&top), Some(&bottom)) = (rows.first(), rows.last()) {
            let limit = top + (bottom - top) * 11 / 20;
            let margin = 8;
            let allowed = |i: usize| {
                let (x, y) = (i % w, i / w);
                y <= limit
                    && x >= margin
                    && x + margin < w
                    && y >= margin
                    && y + margin < h
                    && [i, i - margin, i + margin, i - margin * w, i + margin * w]
                        .iter()
                        .all(|&j| is_object(j))
            };
            hero = peaks(&img, &allowed, 1, 0.0, &[]);
        }
    }
    let extra = peaks(&img, &|_| true, look.extra_glints, 230.0 * scale, &hero);

    for (p, b) in img.px.iter_mut().zip(&halo.px) {
        for c in 0..3 {
            p[c] += b[c] * look.bloom_strength;
        }
    }
    for &(x, y, _) in &hero {
        star(&mut img, x, y, look.hero_glint_size, 1.0);
    }
    for (i, &(x, y, _)) in extra.iter().enumerate() {
        star(&mut img, x, y, 0.36 - 0.04 * i as f32, 0.60);
    }

    let mut bytes = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32 * 2.0 - 1.0;
            let v = (y as f32 + 0.5) / h as f32 * 2.0 - 1.0;
            let shade = 1.0 - look.vignette * (u * u + v * v);
            let c = tone(img.px[y * w + x].map(|v| v * shade));
            let n = hash(hash(x as u32) ^ y as u32);
            // Triangular dither of one 8-bit step.
            let dither = ((n & 0xffff) as f32 + (n >> 16) as f32) / 65_535.0 - 1.0;
            for v in c {
                bytes.push((srgb(v) * 255.0 + dither * 0.75).round().clamp(0.0, 255.0) as u8);
            }
        }
    }
    bytes
}

pub fn write_png(path: &Path, width: u32, height: u32, rgb: &[u8]) {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).expect("create output directory");
    }
    let file = std::fs::File::create(path).expect("create png");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    writer.write_image_data(rgb).expect("png data");
}
