//! Micro-benchmarks for `rust-motion-dng`.
//!
//! Inputs are 1024x768 12-bit RGGB mosaics (a smooth picture plus sensor-like
//! noise) written in memory with the crate's own DNG / lossless JPEG writer
//! (the default `writer` feature). Measured: lossless JPEG (ITU-T T.81 process
//! 14) decoding of one frame, unpacking the raw samples of a tiled lossless
//! JPEG DNG, bilinear-class demosaicing of a float plane, and the full
//! parse + develop pipeline (linearise, white balance, demosaic, colour
//! matrices) for uncompressed and tiled lossless JPEG files.
//!
//! Run with: `cargo bench -p rust-motion-dng --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_dng::color::{bradford, inverse, mul, rec709_to_xyz, xy_to_xyz, D50, D65};
use rust_motion_dng::demosaic::{demosaic, Pattern};
use rust_motion_dng::tiff::tags;
use rust_motion_dng::writer::{lj92, write, Compression, Layout, Options, Value};
use rust_motion_dng::{decode, ljpeg, Dng};

const W: usize = 1024;
const H: usize = 768;
const BITS: u32 = 12;

/// A smooth picture with a little xorshift noise, `BITS` deep, black level 64.
fn mosaic() -> Vec<u16> {
    let mut s = 0x9E37_79B9u32;
    (0..W * H)
        .map(|i| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            let (x, y) = (i % W, i / W);
            let v = 64 + (x * 3 + y * 2) % 3800 + (s & 15) as usize;
            v.min((1 << BITS) - 1) as u16
        })
        .collect()
}

/// Colour tags of a camera whose white-balanced values are Rec. 709.
fn color_tags() -> Vec<(u16, Value)> {
    let to_xyz = rec709_to_xyz().expect("matrix");
    let cm = inverse(&to_xyz).expect("inverse");
    let fm = mul(
        &bradford(&xy_to_xyz(D65), &xy_to_xyz(D50)).expect("bradford"),
        &to_xyz,
    );
    let flat = |m: [[f64; 3]; 3]| m.iter().flatten().copied().collect::<Vec<f64>>();
    vec![
        (tags::COLOR_MATRIX_1, Value::srationals(&flat(cm))),
        (tags::FORWARD_MATRIX_1, Value::srationals(&flat(fm))),
        (tags::CALIBRATION_ILLUMINANT_1, Value::Short(vec![21])),
        (tags::AS_SHOT_NEUTRAL, Value::rationals(&[0.5, 1.0, 0.8])),
    ]
}

fn options(compression: Compression, layout: Layout) -> Options {
    Options {
        width: W,
        height: H,
        bits: BITS,
        compression,
        layout,
        main_tags: color_tags(),
        raw_tags: vec![
            (tags::BLACK_LEVEL, Value::Short(vec![64])),
            (tags::WHITE_LEVEL, Value::Short(vec![4064])),
        ],
        ..Default::default()
    }
}

fn dng(c: &mut Criterion) {
    let mut group = c.benchmark_group("dng");
    group.sample_size(30);
    let px = mosaic();
    group.throughput(Throughput::Elements((W * H) as u64));

    // One frame as a 2-component lossless JPEG (the usual CFA packing).
    let jpeg = lj92(&px, W / 2, H, 2, BITS as u8, 1, 0, 0);
    group.bench_function("ljpeg_decode_1024x768", |b| {
        b.iter(|| black_box(ljpeg::decode(black_box(&jpeg), W * H).expect("decode")))
    });

    let ljpeg_tiled = write(
        &px,
        &options(
            Compression::LosslessJpeg {
                predictor: 1,
                components: 2,
                restart_lines: 0,
                pt: 0,
            },
            Layout::Tiles {
                width: 256,
                height: 256,
            },
        ),
    );
    group.bench_function("raw_ljpeg_tiled_1024x768", |b| {
        b.iter(|| {
            let d = Dng::parse(black_box(&ljpeg_tiled)).expect("parse");
            black_box(d.raw().expect("raw"))
        })
    });

    let plane: Vec<f32> = px.iter().map(|&v| f32::from(v) / 4095.0).collect();
    let rggb = Pattern {
        rows: 2,
        cols: 2,
        colors: vec![0, 1, 1, 2],
    };
    group.bench_function("demosaic_rggb_1024x768", |b| {
        b.iter(|| black_box(demosaic(black_box(&plane), W, H, &rggb)))
    });

    let uncompressed = write(
        &px,
        &options(Compression::None, Layout::Strips { rows: 64 }),
    );
    group.bench_function("develop_uncompressed_1024x768", |b| {
        b.iter(|| black_box(decode(black_box(&uncompressed)).expect("develop")))
    });

    group.bench_function("develop_ljpeg_tiled_1024x768", |b| {
        b.iter(|| black_box(decode(black_box(&ljpeg_tiled)).expect("develop")))
    });

    group.finish();
}

criterion_group!(benches, dng);
criterion_main!(benches);
