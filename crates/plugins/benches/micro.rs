//! Micro-benchmarks for `rust-motion-plugins`.
//!
//! Measures the sandboxed WebAssembly plug-in host using the prebuilt Invert
//! plug-in from the test fixtures (no WASM toolchain needed): module
//! load/validation, manifest parsing and parameter resolution, and full
//! filter runs (band split, wasmi execution, merge) with and without a
//! feathered selection.
//!
//! Run with:
//!
//! ```text
//! cargo bench -p rust-motion-plugins --bench micro
//! ```

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_color::PixelFormat;
use rust_motion_geom::Rect;
use rust_motion_plugins::{Limits, Manifest, Plugin};
use rust_motion_raster::Surface;
use serde_json::json;
use std::hint::black_box;

const INVERT: &[u8] = include_bytes!("../tests/fixtures/invert.wasm");

const MANIFEST: &str = r#"{"id":"org.example.grade","name":"Grade","version":"1.2","kind":"filter",
"description":"colour grade","author":"bench","overlap":2,"area":"canvas",
"params":{"amount":{"type":"number","min":0,"max":10,"default":5},
"radius":{"type":"int","min":0,"max":64,"default":4},
"invert":{"type":"bool","default":false},
"mode":{"type":"choice","options":["soft","hard","linear"],"default":"soft"}}}"#;

fn surface(w: i32, h: i32) -> Surface {
    let mut s = Surface::new(PixelFormat::RGBA8);
    for y in 0..h {
        let row: Vec<f32> = (0..w)
            .flat_map(|x| {
                let v = ((x * 7 + y * 13) % 31) as f32 / 30.0;
                [v, 1.0 - v, (x % 5) as f32 / 4.0, 1.0]
            })
            .collect();
        s.write_region(Rect::new(0, y, w, y + 1), &row);
    }
    s
}

fn selection(w: i32, h: i32) -> Surface {
    let mut s = Surface::new(PixelFormat::GRAY8);
    let (cx, cy, r) = (w as f32 / 2.0, h as f32 / 2.0, w.min(h) as f32 * 0.4);
    for y in 0..h {
        let row: Vec<f32> = (0..w)
            .map(|x| {
                let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
                (1.0 - (d - r) / 16.0).clamp(0.0, 1.0)
            })
            .collect();
        s.write_region(Rect::new(0, y, w, y + 1), &row);
    }
    s
}

fn benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("plugins");

    // Validate + compile the Invert module and read its manifest.
    group.throughput(Throughput::Bytes(INVERT.len() as u64));
    group.bench_function("load_invert_module", |b| {
        b.iter(|| Plugin::load(black_box(INVERT), Limits::default()).unwrap())
    });

    // Parse a 4-parameter manifest and resolve a partial parameter object against it.
    let params = json!({ "amount": 7.5, "mode": "hard" });
    group.throughput(Throughput::Elements(1));
    group.bench_function("manifest_parse_resolve_4_params", |b| {
        b.iter(|| {
            let m = Manifest::parse(black_box(MANIFEST.as_bytes())).unwrap();
            m.resolve_params(&params).unwrap()
        })
    });

    let plugin = Plugin::load(INVERT, Limits::default()).unwrap();
    let no_params = json!({});

    // Invert a full 512x512 RGBA8 layer.
    let (w, h) = (512, 512);
    let src = surface(w, h);
    let canvas = Rect::new(0, 0, w, h);
    group.throughput(Throughput::Elements((w * h) as u64));
    group.bench_function("apply_invert_512x512", |b| {
        b.iter(|| {
            plugin
                .apply(black_box(&src), canvas, None, &no_params)
                .unwrap()
        })
    });

    // Same run limited by a feathered circular selection.
    let sel = selection(w, h);
    group.bench_function("apply_invert_512x512_feathered_selection", |b| {
        b.iter(|| {
            plugin
                .apply(black_box(&src), canvas, Some(&sel), &no_params)
                .unwrap()
        })
    });

    group.finish();
}

criterion_group!(micro, benches);
criterion_main!(micro);
