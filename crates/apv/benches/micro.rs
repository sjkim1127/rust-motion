//! Micro-benchmarks for `rust-motion-apv`.
//!
//! Measures the APV (RFC 9924) intra codec on a deterministic synthetic 640x360 4:2:2 10-bit
//! picture (smooth gradients plus LCG texture): fixed-QP encoding, rate-controlled encoding to
//! the profile's nominal frame budget, single-threaded and tile-parallel decoding into a reused
//! frame, header probing, and the 8x8 forward DCT + quantise and dequantise + inverse DCT
//! kernels over a picture's worth of blocks.
//!
//! Run with: `cargo bench -p rust-motion-apv --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_apv::dct::{fdct8x8, quantize8x8, scale_and_idct8x8};
use rust_motion_apv::{
    decode_frame_into, probe, ChromaFormat, DecodeOptions, Encoder, EncoderConfig, Frame, Profile,
};

const W: u32 = 640;
const H: u32 = 360;
const QP: u8 = 30;

/// 10-bit 4:2:2 test picture: diagonal ramps with low-amplitude LCG texture.
fn picture() -> Frame {
    let mut f = Frame::new(W, H, ChromaFormat::Yuv422, 10, false);
    let mut seed = 0xdead_beefu32;
    let mut noise = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed >> 26
    };
    for y in 0..H {
        for x in 0..W {
            f.y[(y * W + x) as usize] = (64 + (x * 600) / W + (y * 200) / H + noise()) as u16;
        }
    }
    let cw = f.chroma_width();
    for y in 0..H {
        for x in 0..cw {
            let i = (y * cw + x) as usize;
            f.cb[i] = (400 + (x * 200) / cw + noise()) as u16;
            f.cr[i] = (600 - (y * 200) / H + noise()) as u16;
        }
    }
    f
}

fn apv(c: &mut Criterion) {
    let mut group = c.benchmark_group("apv");
    let frame = picture();
    let pixels = u64::from(W * H);

    let mut cfg = EncoderConfig::new(Profile::P422_10, W, H);
    cfg.qp = Some(QP);
    let mut fixed = Encoder::with_config(cfg).expect("valid encoder config");
    let mut rc = Encoder::new(Profile::P422_10, W, H).expect("valid encoder config");

    group.throughput(Throughput::Elements(pixels));
    group.bench_function("encode_422_10_640x360_qp30", |b| {
        b.iter(|| black_box(fixed.encode(black_box(&frame)).expect("encodes").len()))
    });
    group.bench_function("encode_422_10_640x360_rate_control", |b| {
        b.iter(|| black_box(rc.encode(black_box(&frame)).expect("encodes").len()))
    });

    let au = fixed.encode(&frame).expect("encodes");
    let mut out = Frame::new(2, 2, ChromaFormat::Yuv422, 10, false);
    for (name, threads) in [
        ("decode_422_10_640x360_1thread", false),
        ("decode_422_10_640x360_tile_threads", true),
    ] {
        let opts = DecodeOptions {
            bit_depth: None,
            threads,
        };
        group.bench_function(name, |b| {
            b.iter(|| {
                decode_frame_into(black_box(&au), &opts, &mut out).expect("decodes");
                black_box(out.y[0])
            })
        });
    }

    group.throughput(Throughput::Bytes(au.len() as u64));
    group.bench_function("probe_frame_header", |b| {
        b.iter(|| black_box(probe(black_box(&au)).expect("probes").frame_width_in_mbs()))
    });

    // One picture's worth of 8x8 luma blocks.
    let blocks: Vec<[u16; 64]> = (0..(W / 8) * (H / 8))
        .map(|i| {
            let (bx, by) = ((i % (W / 8)) * 8, (i / (W / 8)) * 8);
            std::array::from_fn(|k| frame.y[((by + k as u32 / 8) * W + bx + k as u32 % 8) as usize])
        })
        .collect();
    let flat_q = [16u8; 64];
    group.throughput(Throughput::Elements(blocks.len() as u64));
    group.bench_function("dct8x8_quant_dequant_idct_luma_plane", |b| {
        b.iter(|| {
            let mut acc = 0u64;
            let mut rec = [0u16; 64];
            for blk in &blocks {
                let coeff = quantize8x8(&fdct8x8(black_box(blk), 10), &flat_q, QP, 10);
                scale_and_idct8x8(&coeff, &flat_q, QP, 10, &mut rec);
                acc += u64::from(rec[27]);
            }
            black_box(acc)
        })
    });

    group.finish();
}

criterion_group!(benches, apv);
criterion_main!(benches);
