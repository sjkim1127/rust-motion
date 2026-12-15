//! Micro-benchmarks for `rust-motion-color`.
//!
//! Measures per-pixel compositing with a separable (Multiply) and a
//! non-separable (Color) blend mode, sRGB -> CIE Lab conversion, the
//! colour-managed sRGB -> CMYK conversion (built-in coated CMYK profile), and
//! applying Curves and Hue/Saturation adjustments to a 512x512 float buffer.
//!
//! Run with: `cargo bench -p rust-motion-color --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, BatchSize, Criterion, Throughput};
use rust_motion_color::adjust::{apply, Buffer, CurvePoint, HueRange, ToneSpace};
use rust_motion_color::blend::composite;
use rust_motion_color::convert::{rgb_to_cmyk, srgb_to_lab};
use rust_motion_color::{Adjustment, BlendMode};

const SIDE: usize = 256;
const ADJ_SIDE: i32 = 512;

/// Deterministic pseudo-random RGBA pixels in 0..=1.
fn pixels(n: usize, seed: u32) -> Vec<[f32; 4]> {
    let mut x = seed.wrapping_mul(2_654_435_761) | 1;
    let mut next = move || {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (x >> 8) as f32 / (1u32 << 24) as f32
    };
    (0..n).map(|_| [next(), next(), next(), next()]).collect()
}

fn curve(points: &[(f32, f32)]) -> Vec<CurvePoint> {
    points
        .iter()
        .map(|&(input, output)| CurvePoint { input, output })
        .collect()
}

fn color(c: &mut Criterion) {
    let mut group = c.benchmark_group("color");
    let n = SIDE * SIDE;
    let backdrop = pixels(n, 1);
    let source = pixels(n, 2);

    group.throughput(Throughput::Elements(n as u64));
    for (name, mode) in [
        ("composite_multiply_256x256", BlendMode::Multiply),
        ("composite_color_256x256", BlendMode::Color),
    ] {
        group.bench_function(name, |b| {
            b.iter(|| {
                let mut acc = 0.0;
                for (bd, src) in backdrop.iter().zip(&source) {
                    acc += composite(mode, *bd, *src, 0.8)[0];
                }
                black_box(acc)
            })
        });
    }

    group.bench_function("srgb_to_lab_256x256", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for p in &source {
                acc += srgb_to_lab([p[0], p[1], p[2]])[0];
            }
            black_box(acc)
        })
    });

    // The first call builds the cached ICC transform; keep that out of the loop.
    black_box(rgb_to_cmyk([0.5, 0.5, 0.5]));
    group.bench_function("rgb_to_cmyk_icc_256x256", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for p in &source {
                acc += rgb_to_cmyk([p[0], p[1], p[2]])[3];
            }
            black_box(acc)
        })
    });

    let mut base = Buffer::new(ADJ_SIDE, ADJ_SIDE);
    base.px = pixels((ADJ_SIDE * ADJ_SIDE) as usize, 3);
    group.throughput(Throughput::Elements((ADJ_SIDE * ADJ_SIDE) as u64));

    let s_curve = curve(&[(0.0, 0.0), (0.25, 0.18), (0.75, 0.84), (1.0, 1.0)]);
    let curves = Adjustment::Curves {
        master: s_curve.clone(),
        per_channel: [
            curve(&[(0.0, 0.05), (1.0, 0.95)]),
            Vec::new(),
            curve(&[(0.0, 0.0), (0.5, 0.45), (1.0, 1.0)]),
        ],
        space: ToneSpace::default(),
        black: Vec::new(),
        pencil: false,
    };
    group.bench_function("adjust_curves_512x512", |b| {
        b.iter_batched_ref(
            || base.clone(),
            |buf| apply(&curves, buf),
            BatchSize::LargeInput,
        )
    });

    let hue_sat = Adjustment::HueSaturation {
        hue: 25.0,
        saturation: 15.0,
        lightness: -5.0,
        colorize: false,
        ranges: HueRange::defaults(),
    };
    group.bench_function("adjust_hue_saturation_512x512", |b| {
        b.iter_batched_ref(
            || base.clone(),
            |buf| apply(&hue_sat, buf),
            BatchSize::LargeInput,
        )
    });

    group.finish();
}

criterion_group!(benches, color);
criterion_main!(benches);
