//! Micro-benchmarks for the pure-Rust parts of the WebAssembly bindings, run on the host.
//!
//! The `#[wasm_bindgen]` math functions are ordinary Rust functions when compiled for the host,
//! so this measures their per-call cost without a browser: Remotion-style `interpolate` and
//! `spring`, simplex noise and fBm sampling over a grid, and the scene construction of the
//! `TouchDesignerGenerative` composition the player draws each frame. Only valid inputs are
//! used: an error path would build a `JsValue`, which needs a JavaScript host.
//!
//! Not measured: `WasmPlayer` and `GenerativeCanvas`, which need a DOM canvas.
//!
//! Run:
//!   cargo bench -p rust-motion-wasm --bench micro
//!
//! Smoke check (each benchmark runs once, no timing):
//!   cargo bench -p rust-motion-wasm --bench micro -- --test

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_composition::{NativeComposition, NativeCompositionContext};
use rust_motion_wasm::{
    wasm_fbm2d, wasm_interpolate, wasm_noise2d, wasm_spring, TouchDesignerGenerativeComposition,
};

const SAMPLES: usize = 1_000;
const GRID: usize = 32;

fn bench_wasm(c: &mut Criterion) {
    let mut group = c.benchmark_group("wasm");

    // interpolate over a 4-stop range, sweeping inputs inside and outside it.
    let input_range = [0.0, 30.0, 60.0, 90.0];
    let output_range = [0.0, 1.0, 0.25, 1.0];
    let inputs: Vec<f64> = (0..SAMPLES).map(|i| i as f64 * 0.12 - 10.0).collect();
    group.throughput(Throughput::Elements(SAMPLES as u64));
    group.bench_function("interpolate_1000", |b| {
        b.iter(|| {
            let mut sum = 0.0;
            for &x in &inputs {
                sum += wasm_interpolate(
                    black_box(x),
                    black_box(&input_range),
                    black_box(&output_range),
                    None,
                    None,
                )
                .expect("valid ranges");
            }
            sum
        })
    });

    // spring evaluated for every frame of a 4 s, 30 fps animation.
    let frames = 120;
    group.throughput(Throughput::Elements(frames));
    group.bench_function("spring_120_frames", |b| {
        b.iter(|| {
            let mut sum = 0.0;
            for frame in 0..frames {
                sum += wasm_spring(
                    black_box(frame as f64),
                    30.0,
                    Some(10.0),
                    Some(1.0),
                    Some(100.0),
                    None,
                );
            }
            sum
        })
    });

    // Noise sampling over a 32x32 grid. Each call rebuilds the seeded generator, which dominates.
    group.throughput(Throughput::Elements((GRID * GRID) as u64));
    group.bench_function("noise2d_32x32", |b| {
        b.iter(|| {
            let mut sum = 0.0;
            for y in 0..GRID {
                for x in 0..GRID {
                    sum += wasm_noise2d(black_box(x as f64 * 0.05), black_box(y as f64 * 0.05));
                }
            }
            sum
        })
    });
    group.bench_function("fbm2d_32x32_4oct", |b| {
        b.iter(|| {
            let mut sum = 0.0;
            for y in 0..GRID {
                for x in 0..GRID {
                    sum += wasm_fbm2d(
                        black_box(x as f64 * 0.05),
                        black_box(y as f64 * 0.05),
                        4,
                        None,
                        None,
                    );
                }
            }
            sum
        })
    });

    // Scene construction for one player frame (no rasterization).
    let composition = TouchDesignerGenerativeComposition;
    let props = serde_json::json!({ "title": "bench" });
    let context = NativeCompositionContext {
        width: 640,
        height: 360,
        fps: 30.0,
        duration_in_frames: 300,
    };
    group.throughput(Throughput::Elements(1));
    group.bench_function("touchdesigner_scene_640x360", |b| {
        b.iter(|| {
            composition
                .render(black_box(42), black_box(&props), context)
                .expect("scene")
        })
    });

    group.finish();
}

criterion_group!(benches, bench_wasm);
criterion_main!(benches);
