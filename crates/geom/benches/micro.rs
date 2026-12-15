//! Micro-benchmarks for `rust-motion-geom`.
//!
//! Measures the warp kernels that run per vertex when text and shapes are warped: the forward
//! map of a preset warp (through `Warp::map`, which prepares the style on every call, and through
//! a prepared `StyleWarp`), evaluation of a custom 8x8-patch Bezier mesh, splitting a preset into
//! an editable mesh, the nearest-parameter search used for split-line placement, and a mesh pull
//! (the interactive drag). All sweeps use a 128x128 grid of points over a 1024x768 box.
//!
//! Run with: `cargo bench -p rust-motion-geom --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_geom::warp::{BezierMesh, StyleWarp, Warp, WarpStyle};

const GRID: usize = 128;
const BOUNDS: [f64; 4] = [0.0, 0.0, 1024.0, 768.0];

/// `GRID x GRID` points spread over `BOUNDS`.
fn grid_points() -> Vec<(f64, f64)> {
    let (w, h) = (BOUNDS[2] - BOUNDS[0], BOUNDS[3] - BOUNDS[1]);
    (0..GRID)
        .flat_map(|j| {
            (0..GRID).map(move |i| {
                (
                    BOUNDS[0] + w * i as f64 / (GRID - 1) as f64,
                    BOUNDS[1] + h * j as f64 / (GRID - 1) as f64,
                )
            })
        })
        .collect()
}

/// An 8x8-patch mesh with every control point displaced by a smooth wave.
fn wavy_mesh() -> BezierMesh {
    BezierMesh::identity(BOUNDS, 8, 8)
        .map_points(|[x, y]| [x + 24.0 * (y * 0.013).sin(), y + 18.0 * (x * 0.011).cos()])
}

fn geom(c: &mut Criterion) {
    let mut group = c.benchmark_group("geom");
    let points = grid_points();
    group.throughput(Throughput::Elements(points.len() as u64));

    let preset = Warp {
        h_distort: 20.0,
        ..Warp::preset(WarpStyle::Flag, 50.0, BOUNDS)
    };
    group.bench_function("warp_map_preset_128x128", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for &(x, y) in &points {
                let (u, v) = preset.map(black_box(x), black_box(y));
                acc += u + v;
            }
            black_box(acc)
        })
    });

    let prepared = StyleWarp::new(WarpStyle::Flag, 50.0, 20.0, 0.0, false, BOUNDS)
        .expect("a non-zero preset warp is prepared");
    group.bench_function("style_warp_apply_128x128", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for &(x, y) in &points {
                let (u, v) = prepared.apply(black_box(x), black_box(y));
                acc += u + v;
            }
            black_box(acc)
        })
    });

    let custom = Warp::custom(wavy_mesh(), BOUNDS);
    group.bench_function("warp_map_custom_mesh_8x8_128x128", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for &(x, y) in &points {
                let (u, v) = custom.map(black_box(x), black_box(y));
                acc += u + v;
            }
            black_box(acc)
        })
    });

    group.throughput(Throughput::Elements(1));
    group.bench_function("warp_to_mesh_16x16", |b| {
        b.iter(|| black_box(black_box(&preset).to_mesh(16, 16)))
    });

    let mesh = wavy_mesh();
    let queries: Vec<[f64; 2]> = points
        .iter()
        .step_by(GRID * 8 + 7)
        .map(|&(x, y)| [x, y])
        .collect();
    group.throughput(Throughput::Elements(queries.len() as u64));
    group.bench_function("mesh_param_at", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for &q in &queries {
                let (s, t) = mesh.param_at(black_box(q));
                acc += s + t;
            }
            black_box(acc)
        })
    });

    let base = mesh.points.clone();
    let mut pulled = mesh.clone();
    group.throughput(Throughput::Elements(1));
    group.bench_function("mesh_pull_8x8", |b| {
        b.iter(|| {
            pulled.pull(&base, black_box(0.43), black_box(0.57), [35.0, -20.0]);
            black_box(pulled.points[0])
        })
    });

    group.finish();
}

criterion_group!(benches, geom);
criterion_main!(benches);
