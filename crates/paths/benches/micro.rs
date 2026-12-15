//! Micro-benchmarks for `rust-motion-paths`.
//!
//! Measures the per-frame SVG path work of stroke animations on a synthetic 2000-segment path
//! (mixed lines, cubics, quadratics and arcs over 20 subpaths): parsing, total length,
//! point-at-length sampling (which re-parses the string per call, as the API does), Trim Paths,
//! morphing between two paths, and bounding-box computation.
//!
//! Run with: `cargo bench -p rust-motion-paths --bench micro`

use std::fmt::Write as _;
use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_paths::{
    get_bounding_box, get_instructions_length, get_point_at_length, interpolate_path, parse_path,
    trim_paths, TrimMode,
};

const SUBPATHS: usize = 20;
const SEGMENTS_PER_SUBPATH: usize = 100;
const SEGMENTS: usize = SUBPATHS * SEGMENTS_PER_SUBPATH;

/// Minimal LCG so inputs are deterministic without extra dependencies.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    fn coord(&mut self) -> f64 {
        self.next() * 1000.0
    }
}

/// A path of `SUBPATHS` closed subpaths cycling through L, C, Q and A commands.
fn synthetic_path(seed: u64) -> String {
    let mut rng = Lcg(seed);
    let mut d = String::new();
    for _ in 0..SUBPATHS {
        let _ = write!(d, "M {:.2} {:.2} ", rng.coord(), rng.coord());
        for i in 0..SEGMENTS_PER_SUBPATH {
            let _ = match i % 4 {
                0 => write!(d, "L {:.2} {:.2} ", rng.coord(), rng.coord()),
                1 => write!(
                    d,
                    "C {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} ",
                    rng.coord(),
                    rng.coord(),
                    rng.coord(),
                    rng.coord(),
                    rng.coord(),
                    rng.coord()
                ),
                2 => write!(
                    d,
                    "Q {:.2} {:.2} {:.2} {:.2} ",
                    rng.coord(),
                    rng.coord(),
                    rng.coord(),
                    rng.coord()
                ),
                _ => write!(
                    d,
                    "A {:.2} {:.2} 0 0 1 {:.2} {:.2} ",
                    20.0 + rng.coord() * 0.2,
                    20.0 + rng.coord() * 0.2,
                    rng.coord(),
                    rng.coord()
                ),
            };
        }
        d.push_str("Z ");
    }
    d
}

fn paths(c: &mut Criterion) {
    let mut group = c.benchmark_group("paths");
    let d = synthetic_path(1);
    let d2 = synthetic_path(2);
    let insts = parse_path(&d).expect("synthetic path parses");
    let total = get_instructions_length(&insts);

    group.throughput(Throughput::Elements(SEGMENTS as u64));
    group.bench_function("parse_path_2000_segments", |b| {
        b.iter(|| black_box(parse_path(black_box(&d))))
    });

    group.bench_function("instructions_length_2000_segments", |b| {
        b.iter(|| black_box(get_instructions_length(black_box(&insts))))
    });

    group.bench_function("trim_paths_individually", |b| {
        b.iter(|| {
            black_box(trim_paths(
                black_box(&insts),
                0.15,
                0.8,
                0.25,
                TrimMode::Individually,
            ))
        })
    });

    group.bench_function("interpolate_path_halfway", |b| {
        b.iter(|| black_box(interpolate_path(black_box(&d), black_box(&d2), 0.5)))
    });

    group.bench_function("bounding_box_2000_segments", |b| {
        b.iter(|| black_box(get_bounding_box(black_box(&d))))
    });

    // 16 samples along the path; each call parses the string again.
    const SAMPLES: usize = 16;
    group.throughput(Throughput::Elements(SAMPLES as u64));
    group.bench_function("point_at_length_16_samples", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for i in 0..SAMPLES {
                let p = get_point_at_length(&d, total * i as f64 / SAMPLES as f64);
                acc += p.x + p.y;
            }
            black_box(acc)
        })
    });

    group.finish();
}

criterion_group!(benches, paths);
criterion_main!(benches);
