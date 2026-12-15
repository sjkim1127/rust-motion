//! Micro-benchmarks for `rust-motion-inpaint`.
//!
//! Measures multi-scale PatchMatch completion (default parameters: 7x7
//! patches, 8 EM iterations at the coarsest level) on a small blemish and a
//! larger disc hole, and the harmonic membrane fill on 256x256 and 512x512
//! RGB images. Inputs are a smooth gradient plus deterministic fine noise.
//!
//! Completion uses rayon internally (results are thread-count independent).
//!
//! Run with: `cargo bench -p rust-motion-inpaint --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_inpaint::{complete, membrane_fill, CompleteParams};

const CH: usize = 3;

/// Smooth gradient plus deterministic fine noise (RGB).
fn texture(w: usize, h: usize) -> Vec<f32> {
    let mut x = 7u64;
    (0..w * h)
        .flat_map(|i| {
            x = x
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let n = ((x >> 33) % 1000) as f32 / 1000.0 * 0.04 - 0.02;
            let (px, py) = ((i % w) as f32, (i / w) as f32);
            [
                0.3 + 0.4 * px / w as f32 + n,
                0.5 + 0.2 * py / h as f32 + n,
                0.4 + n,
            ]
        })
        .collect()
}

fn disc(w: usize, h: usize, r: f32) -> Vec<bool> {
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    (0..w * h)
        .map(|i| ((i % w) as f32 - cx).hypot((i / w) as f32 - cy) < r)
        .collect()
}

fn inpaint(c: &mut Criterion) {
    let mut group = c.benchmark_group("inpaint");
    group.sample_size(20);
    let params = CompleteParams::default();

    for (name, side, radius) in [
        ("complete_128_hole_r10", 128usize, 10.0f32),
        ("complete_256_hole_r24", 256, 24.0),
    ] {
        let img = texture(side, side);
        let hole = disc(side, side, radius);
        let hole_px = hole.iter().filter(|h| **h).count();
        group.throughput(Throughput::Elements(hole_px as u64));
        group.bench_function(name, |b| {
            b.iter(|| black_box(complete(side, side, CH, black_box(&img), &hole, &params)))
        });
    }

    for (name, side, radius) in [
        ("membrane_fill_256_hole_r40", 256usize, 40.0f32),
        ("membrane_fill_512_hole_r80", 512, 80.0),
    ] {
        let img = texture(side, side);
        let hole = disc(side, side, radius);
        let hole_px = hole.iter().filter(|h| **h).count();
        group.throughput(Throughput::Elements(hole_px as u64));
        group.bench_function(name, |b| {
            b.iter(|| black_box(membrane_fill(side, side, CH, black_box(&img), &hole)))
        });
    }

    group.finish();
}

criterion_group!(benches, inpaint);
criterion_main!(benches);
