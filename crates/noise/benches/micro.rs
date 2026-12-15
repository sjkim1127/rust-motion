//! Micro-benchmarks for `rust-motion-noise`.
//!
//! Measures the per-sample cost of the simplex kernels (2D/3D/4D) over a
//! 256x256 sample grid, 4-octave fBm, batch point warping, and the
//! permutation-table construction done when a generator is seeded.
//!
//! Run with: `cargo bench -p rust-motion-noise --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_noise::{fbm_2d_with_noise, warp_points_2d, FbmOptions, SimplexNoise};

const GRID: usize = 256;

fn noise(c: &mut Criterion) {
    let mut group = c.benchmark_group("noise");
    let samples = (GRID * GRID) as u64;

    let n2 = SimplexNoise::new_2d(12345);
    let n3 = SimplexNoise::new_3d(12345);
    let n4 = SimplexNoise::new_4d(12345);

    group.throughput(Throughput::Elements(samples));
    group.bench_function("simplex_2d_256x256", |b| {
        b.iter(|| {
            let mut sum = 0.0;
            for y in 0..GRID {
                for x in 0..GRID {
                    sum += n2.noise_2d(x as f64 * 0.031, y as f64 * 0.027);
                }
            }
            black_box(sum)
        })
    });

    group.bench_function("simplex_3d_256x256", |b| {
        b.iter(|| {
            let mut sum = 0.0;
            for y in 0..GRID {
                for x in 0..GRID {
                    sum += n3.noise_3d(x as f64 * 0.031, y as f64 * 0.027, 0.5);
                }
            }
            black_box(sum)
        })
    });

    group.bench_function("simplex_4d_256x256", |b| {
        b.iter(|| {
            let mut sum = 0.0;
            for y in 0..GRID {
                for x in 0..GRID {
                    sum += n4.noise_4d(x as f64 * 0.031, y as f64 * 0.027, 0.5, 1.25);
                }
            }
            black_box(sum)
        })
    });

    let opts = FbmOptions::new(4, 2.0, 0.5);
    group.bench_function("fbm_2d_4oct_256x256", |b| {
        b.iter(|| {
            let mut sum = 0.0;
            for y in 0..GRID {
                for x in 0..GRID {
                    sum += fbm_2d_with_noise(&n2, x as f64 * 0.011, y as f64 * 0.013, &opts);
                }
            }
            black_box(sum)
        })
    });

    let points: Vec<(f64, f64)> = (0..GRID * GRID)
        .map(|i| ((i % GRID) as f64 * 3.0, (i / GRID) as f64 * 3.0))
        .collect();
    group.bench_function("warp_points_2d_65536", |b| {
        b.iter(|| black_box(warp_points_2d(7u32, black_box(&points), 4.0, 0.01)))
    });

    group.throughput(Throughput::Elements(1));
    group.bench_function("seed_new_4d", |b| {
        b.iter(|| black_box(SimplexNoise::new_4d(black_box("seed-string"))))
    });

    group.finish();
}

criterion_group!(benches, noise);
criterion_main!(benches);
