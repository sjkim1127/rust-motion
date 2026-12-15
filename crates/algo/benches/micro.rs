//! Micro-benchmarks for `rust-motion-algo`.
//!
//! Measures the most-used CPU hot paths on deterministic synthetic images (a photo-like
//! gradient with flat shapes and hashed grain):
//!
//! - filters through the tiled `apply_in` path on a 512x512 RGBA8 layer: Gaussian Blur
//!   (radius 10), Motion Blur (30 deg, 25 px) and Median (radius 4, a rank filter);
//! - selection: Feather (Gaussian, radius 12) of a 1024x1024 mask, and the 8-bit magic wand
//!   flood fill (contiguous, anti-aliased) on 512x512;
//! - Indexed Color: adaptive 64-colour palette + Floyd-Steinberg quantisation of 256x256;
//! - content-aware scale: seam carving 256x192 RGB down by 32 columns;
//! - Image Size: bicubic downscale of a 1024x1024 RGBA8 surface to 512x512.
//!
//! Run with: `cargo bench -p rust-motion-algo --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_algo::quantize::{build_palette, quantize, Dither, Forced, PaletteKind};
use rust_motion_algo::resample::{resize_surface, Resample};
use rust_motion_algo::seam::carve_width;
use rust_motion_algo::selection::{feather, wand_region};
use rust_motion_algo::{apply_in, output_area, FilterParams};
use rust_motion_color::PixelFormat;
use rust_motion_geom::Rect;
use rust_motion_raster::Surface;

/// Cheap integer hash for deterministic grain.
fn hash(x: u32, y: u32) -> u32 {
    let mut h = x.wrapping_mul(0x9e37_79b9) ^ y.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^ (h >> 12)
}

/// Straight RGBA in 0..1: a sky-like vertical gradient, three flat discs and a flat band,
/// with light grain everywhere except the flat shapes.
fn pixel(x: usize, y: usize, w: usize, h: usize) -> [f32; 4] {
    let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
    let discs = [
        (0.3, 0.35, 0.15, [0.85, 0.25, 0.2]),
        (0.65, 0.5, 0.2, [0.2, 0.6, 0.3]),
        (0.45, 0.75, 0.12, [0.95, 0.85, 0.3]),
    ];
    for (cx, cy, r, c) in discs {
        if (u - cx).powi(2) + (v - cy).powi(2) < r * r {
            return [c[0], c[1], c[2], 1.0];
        }
    }
    if v > 0.9 {
        return [0.2, 0.18, 0.15, 1.0];
    }
    let g = (hash(x as u32, y as u32) & 0xff) as f32 / 255.0 * 0.04 - 0.02;
    [
        0.35 + 0.3 * v + g,
        0.55 + 0.2 * v + g,
        0.9 - 0.1 * u + g,
        1.0,
    ]
}

fn rgba_f32(w: usize, h: usize) -> Vec<[f32; 4]> {
    (0..w * h).map(|i| pixel(i % w, i / w, w, h)).collect()
}

fn rgba8(w: usize, h: usize) -> Vec<[u8; 4]> {
    rgba_f32(w, h)
        .into_iter()
        .map(|p| p.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8))
        .collect()
}

fn surface(n: i32) -> Surface {
    let bytes: Vec<u8> = rgba8(n as usize, n as usize)
        .into_iter()
        .flatten()
        .collect();
    Surface::from_interleaved(PixelFormat::RGBA8, Rect::new(0, 0, n, n), &bytes)
}

fn algo(c: &mut Criterion) {
    let mut group = c.benchmark_group("algo");

    // ---- Filters through the tiled document path ----
    let n = 512;
    let canvas = Rect::new(0, 0, n, n);
    let layer = surface(n);
    group.throughput(Throughput::Elements(canvas.size().area()));
    for (name, params) in [
        (
            "gaussian_blur_r10_512_rgba8",
            FilterParams::GaussianBlur { radius: 10.0 },
        ),
        (
            "motion_blur_30deg_25px_512_rgba8",
            FilterParams::MotionBlur {
                angle: 30.0,
                distance: 25.0,
            },
        ),
        ("median_r4_512_rgba8", FilterParams::Median { radius: 4.0 }),
    ] {
        let area = output_area(&params, layer.content_bounds(), canvas, None).intersect(&canvas);
        group.bench_function(name, |b| {
            b.iter(|| {
                black_box(apply_in(
                    &layer,
                    black_box(&params),
                    area,
                    canvas,
                    None,
                    canvas,
                ))
            })
        });
    }

    // ---- Selection ----
    let m = 1024usize;
    let mask: Vec<f32> = (0..m * m)
        .map(|i| {
            let (x, y) = ((i % m) as f32 - 512.0, (i / m) as f32 - 480.0);
            let ellipse = (x / 380.0).powi(2) + (y / 260.0).powi(2) < 1.0;
            let notch = x > 100.0 && y.abs() < 60.0;
            f32::from(u8::from(ellipse && !notch))
        })
        .collect();
    group.throughput(Throughput::Elements((m * m) as u64));
    group.bench_function("selection_feather_r12_1024", |b| {
        b.iter(|| black_box(feather(black_box(&mask), m, m, 12.0)))
    });

    let wand_img = rgba8(n as usize, n as usize);
    group.throughput(Throughput::Elements(canvas.size().area()));
    group.bench_function("magic_wand_contiguous_aa_512", |b| {
        b.iter(|| {
            black_box(wand_region(
                black_box(&wand_img),
                canvas,
                (5, 5),
                32.0,
                true,
                true,
            ))
        })
    });

    // ---- Indexed Color ----
    let q = 256usize;
    let qpx = rgba_f32(q, q);
    group.throughput(Throughput::Elements((q * q) as u64));
    group.bench_function("quantize_adaptive64_diffusion_256", |b| {
        b.iter(|| {
            let mut px = qpx.clone();
            let pal = build_palette(&px, PaletteKind::Adaptive, 64, Forced::None)
                .expect("adaptive palette builds");
            black_box(quantize(&mut px, q, &pal, Dither::Diffusion, 1.0, None))
        })
    });

    // ---- Content-aware scale ----
    let (sw, sh) = (256usize, 192usize);
    let rgb: Vec<f32> = rgba_f32(sw, sh)
        .into_iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    group.throughput(Throughput::Elements(32));
    group.bench_function("seam_carve_256x192_minus_32_cols", |b| {
        b.iter(|| black_box(carve_width(sw, sh, 3, black_box(&rgb), None, sw - 32)))
    });

    // ---- Image Size ----
    let big = surface(1024);
    group.throughput(Throughput::Elements(512 * 512));
    group.bench_function("resize_bicubic_1024_to_512_rgba8", |b| {
        b.iter(|| black_box(resize_surface(black_box(&big), 0.5, 0.5, Resample::Bicubic)))
    });

    group.finish();
}

criterion_group!(benches, algo);
criterion_main!(benches);
