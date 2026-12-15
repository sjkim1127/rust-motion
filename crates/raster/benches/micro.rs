//! Micro-benchmarks for `rust-motion-raster`.
//!
//! Measures the tiled surface's hot paths on a 1024x1024 RGBA8 surface (16
//! tiles of 256x256): importing and exporting interleaved bytes, reading
//! straight RGBA floats, writing a float region that straddles tile
//! boundaries, converting to 32-bit float, and a sub-tile translation.
//!
//! Run with: `cargo bench -p rust-motion-raster --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, BatchSize, Criterion, Throughput};
use rust_motion_color::PixelFormat;
use rust_motion_geom::Rect;
use rust_motion_raster::Surface;

const SIDE: i32 = 1024;

fn bytes(n: usize) -> Vec<u8> {
    let mut x = 0x1234_5678u32;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect()
}

fn raster(c: &mut Criterion) {
    let mut group = c.benchmark_group("raster");
    let full = Rect::new(0, 0, SIDE, SIDE);
    let px = (SIDE * SIDE) as usize;
    let rgba8 = bytes(px * 4);
    let surface = Surface::from_interleaved(PixelFormat::RGBA8, full, &rgba8);

    group.throughput(Throughput::Bytes((px * 4) as u64));
    group.bench_function("from_interleaved_rgba8_1024", |b| {
        b.iter(|| {
            black_box(Surface::from_interleaved(
                PixelFormat::RGBA8,
                full,
                black_box(&rgba8),
            ))
        })
    });

    group.bench_function("to_interleaved_rgba8_1024", |b| {
        b.iter(|| black_box(surface.to_interleaved(black_box(full))))
    });

    group.throughput(Throughput::Elements(px as u64));
    let mut out = vec![[0.0f32; 4]; px];
    group.bench_function("read_rgba_into_rgba8_1024", |b| {
        b.iter(|| {
            surface.read_rgba_into(black_box(full), &mut out);
            black_box(&out);
        })
    });

    // An unaligned region: touches 25 tiles, most of them partially.
    let region = Rect::new(37, 19, 37 + SIDE, 19 + SIDE);
    let floats: Vec<f32> = rgba8.iter().map(|&v| v as f32 / 255.0).collect();
    group.bench_function("write_region_unaligned_1024", |b| {
        b.iter_batched_ref(
            || surface.clone(),
            |s| s.write_region(region, black_box(&floats)),
            BatchSize::LargeInput,
        )
    });

    group.bench_function("convert_rgba8_to_rgba32f_1024", |b| {
        b.iter(|| black_box(surface.convert(PixelFormat::RGBA32F)))
    });

    group.bench_function("translated_13_7_1024", |b| {
        b.iter(|| black_box(surface.translated(13, 7, full)))
    });

    group.finish();
}

criterion_group!(benches, raster);
criterion_main!(benches);
