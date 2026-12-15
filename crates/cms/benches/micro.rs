//! Micro-benchmarks for `rust-motion-cms`.
//!
//! Measures ICC profile parsing (the shipped 230 KiB coated CMYK LUT profile),
//! building an sRGB -> CMYK transform (link, BPC, table precomputation),
//! 8-bit buffer conversion through a matrix/shaper transform (sRGB -> Display
//! P3) and through 3D/4D CLUT transforms (sRGB <-> CMYK), float conversion,
//! and sampling a 33^3 display LUT for the GPU.
//!
//! Buffer conversions use the crate's default `threads` feature (rayon), as in
//! production.
//!
//! Run with: `cargo bench -p rust-motion-cms --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_cms::builtin::COATED_CMYK_ICC;
use rust_motion_cms::{Builtin, Intent, Lut3d, Profile, Transform};

const SIDE: usize = 512;

fn bytes(n: usize, seed: u32) -> Vec<u8> {
    let mut x = seed | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

fn transform(src: Builtin, dst: Builtin) -> Transform {
    Transform::new(
        src.profile(),
        dst.profile(),
        Intent::RelativeColorimetric,
        true,
    )
    .expect("transform")
}

fn cms(c: &mut Criterion) {
    let mut group = c.benchmark_group("cms");
    let px = SIDE * SIDE;

    group.throughput(Throughput::Bytes(COATED_CMYK_ICC.len() as u64));
    group.bench_function("parse_coated_cmyk_icc", |b| {
        b.iter(|| black_box(Profile::parse(black_box(COATED_CMYK_ICC)).expect("parse")))
    });

    group.throughput(Throughput::Elements(1));
    group.bench_function("build_srgb_to_cmyk", |b| {
        b.iter(|| black_box(transform(Builtin::Srgb, Builtin::CoatedCmyk)))
    });

    group.throughput(Throughput::Elements(px as u64));

    let rgba = bytes(px * 4, 7);
    let to_p3 = transform(Builtin::Srgb, Builtin::DisplayP3);
    let mut out_rgba = vec![0u8; px * 4];
    group.bench_function("u8_srgb_to_p3_rgba_512x512", |b| {
        b.iter(|| {
            to_p3.convert_u8(black_box(&rgba), 4, &mut out_rgba, 4, true);
            black_box(&out_rgba);
        })
    });

    let to_cmyk = transform(Builtin::Srgb, Builtin::CoatedCmyk);
    let mut out_cmyk = vec![0u8; px * 4];
    group.bench_function("u8_srgb_to_cmyk_512x512", |b| {
        b.iter(|| {
            to_cmyk.convert_u8(black_box(&rgba), 4, &mut out_cmyk, 4, false);
            black_box(&out_cmyk);
        })
    });

    let cmyk = bytes(px * 4, 11);
    let from_cmyk = transform(Builtin::CoatedCmyk, Builtin::Srgb);
    let mut out_rgb = vec![0u8; px * 3];
    group.bench_function("u8_cmyk_to_srgb_512x512", |b| {
        b.iter(|| {
            from_cmyk.convert_u8(black_box(&cmyk), 4, &mut out_rgb, 3, false);
            black_box(&out_rgb);
        })
    });

    let rgba_f: Vec<f32> = rgba.iter().map(|&v| v as f32 / 255.0).collect();
    let to_2020 = transform(Builtin::Srgb, Builtin::Rec2020);
    let mut out_f = vec![0f32; px * 4];
    group.bench_function("f32_srgb_to_rec2020_512x512", |b| {
        b.iter(|| {
            to_2020.convert_f32(black_box(&rgba_f), 4, &mut out_f, 4, true);
            black_box(&out_f);
        })
    });

    group.throughput(Throughput::Elements(33 * 33 * 33));
    group.bench_function("lut3d_33_srgb_to_p3", |b| {
        b.iter(|| black_box(Lut3d::from_transform(&to_p3, 33)))
    });

    group.finish();
}

criterion_group!(benches, cms);
criterion_main!(benches);
