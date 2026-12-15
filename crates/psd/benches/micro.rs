//! Micro-benchmarks for `rust-motion-psd`.
//!
//! Inputs are synthetic 512x512 images (smooth gradients, flat areas and a
//! noisy band, so both RLE and zlib see realistic redundancy) generated in
//! code; whole files are built in memory with the crate's own `PsdBuilder`.
//! Measured: PackBits RLE planar encoding and decoding of four 8-bit planes,
//! ZIP-with-prediction decoding of four 16-bit planes, writing a 4-layer RLE
//! document, and parsing a document then decoding every layer and the merged
//! composite to RGBA8.
//!
//! Run with: `cargo bench -p rust-motion-psd --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_psd::compression::{decode_planes, encode_planes};
use rust_motion_psd::{
    Compression, LayerSpec, PixelData, PlaneLayout, PsdBuilder, PsdFile, Version,
};

const SIDE: usize = 512;
const LAYERS: usize = 4;

/// One sample at (x, y) of plane `p`: gradient, flat block, noisy band.
fn sample(x: usize, y: usize, p: usize, noise: &mut u32) -> u8 {
    *noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    if (128..256).contains(&y) {
        (*noise >> 24) as u8
    } else if x < SIDE / 3 {
        (40 * p + 30) as u8
    } else {
        ((x + 2 * y + 17 * p) / 4) as u8
    }
}

/// `planes` planar 8-bit planes.
fn planar8(planes: usize, seed: u32) -> Vec<u8> {
    let mut n = seed | 1;
    let mut out = Vec::with_capacity(planes * SIDE * SIDE);
    for p in 0..planes {
        for y in 0..SIDE {
            for x in 0..SIDE {
                out.push(sample(x, y, p, &mut n));
            }
        }
    }
    out
}

/// Interleaved RGBA8 pixels.
fn rgba8(seed: u32) -> Vec<u8> {
    let mut n = seed | 1;
    let mut out = Vec::with_capacity(SIDE * SIDE * 4);
    for y in 0..SIDE {
        for x in 0..SIDE {
            for p in 0..4 {
                out.push(if p == 3 { 255 } else { sample(x, y, p, &mut n) });
            }
        }
    }
    out
}

fn document() -> PsdBuilder {
    let mut b = PsdBuilder::new(SIDE as u32, SIDE as u32);
    for i in 0..LAYERS {
        b.push_layer(LayerSpec::new(
            format!("Layer {i}"),
            0,
            0,
            SIDE as u32,
            SIDE as u32,
            PixelData::Rgba8(rgba8(i as u32 + 1)),
        ));
    }
    b.composite(PixelData::Rgba8(rgba8(99)));
    b
}

fn psd(c: &mut Criterion) {
    let mut group = c.benchmark_group("psd");

    let layout8 = PlaneLayout {
        planes: 4,
        width: SIDE,
        height: SIDE,
        depth: 8,
        version: Version::Psd,
    };
    let raw8 = planar8(4, 7);
    group.throughput(Throughput::Bytes(raw8.len() as u64));
    group.bench_function("rle_encode_4x512x512_8bit", |b| {
        b.iter(|| black_box(encode_planes(Compression::Rle, black_box(&raw8), &layout8)))
    });

    let rle = encode_planes(Compression::Rle, &raw8, &layout8).expect("encode");
    group.bench_function("rle_decode_4x512x512_8bit", |b| {
        b.iter(|| black_box(decode_planes(Compression::Rle, black_box(&rle), &layout8)))
    });

    let layout16 = PlaneLayout {
        depth: 16,
        ..layout8
    };
    // 16-bit big-endian samples: the 8-bit picture scaled up plus a low byte.
    let raw16: Vec<u8> = raw8
        .iter()
        .enumerate()
        .flat_map(|(i, &v)| [v, (i as u8) & 0x0f])
        .collect();
    let zip = encode_planes(Compression::ZipPrediction, &raw16, &layout16).expect("encode");
    group.throughput(Throughput::Bytes(raw16.len() as u64));
    group.bench_function("zip_prediction_decode_4x512x512_16bit", |b| {
        b.iter(|| {
            black_box(decode_planes(
                Compression::ZipPrediction,
                black_box(&zip),
                &layout16,
            ))
        })
    });

    let builder = document();
    let decoded_bytes = ((LAYERS + 1) * SIDE * SIDE * 4) as u64;
    group.throughput(Throughput::Bytes(decoded_bytes));
    group.bench_function("build_rle_4_layers_512", |b| {
        b.iter(|| black_box(builder.to_bytes().expect("write")))
    });

    let file = builder.to_bytes().expect("write");
    group.bench_function("parse_decode_rgba8_4_layers_512", |b| {
        b.iter(|| {
            let psd = PsdFile::from_bytes(black_box(&file)).expect("parse");
            for layer in psd.iter_layers() {
                black_box(layer.rgba8().expect("layer"));
            }
            black_box(psd.composite_rgba8().expect("composite"))
        })
    });

    group.finish();
}

criterion_group!(benches, psd);
criterion_main!(benches);
