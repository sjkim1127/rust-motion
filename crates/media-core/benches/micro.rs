//! Micro-benchmarks for `rust-motion-media-core`.
//!
//! This crate is mostly plain data types; the benchmarks cover the few pieces of logic that run
//! per stream or per packet in the media pipeline: frame-rate rationalisation
//! (`Rational::from_fps` over a mix of integer, NTSC and odd rates), CICP code-point mapping in
//! both directions for primaries / transfer / matrix, and cloning a 64 KiB `EncodedPacket` and a
//! 1280x720 YUV 4:2:0 `VideoFrame` (the cost a muxer or encoder adapter pays when it copies one).
//!
//! Run with: `cargo bench -p rust-motion-media-core --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_media_core::{
    ColorDescription, ColorPrimaries, EncodedPacket, MatrixCoefficients, Rational,
    TransferCharacteristics, VideoFrame, VideoFrameBuffer,
};

fn media_core(c: &mut Criterion) {
    let mut group = c.benchmark_group("media-core");

    // Integer, NTSC (x/1.001), fractional and invalid rates, 1024 values in total.
    let base = [
        23.976, 24.0, 25.0, 29.97, 30.0, 47.952, 50.0, 59.94, 60.0, 12.5, 14.985, 119.88, 0.0,
        -1.0, 7.3,
    ];
    let fps: Vec<f64> = (0..1024)
        .map(|i| {
            base[i % base.len()]
                + if i.is_multiple_of(7) {
                    0.0001 * i as f64
                } else {
                    0.0
                }
        })
        .collect();
    group.throughput(Throughput::Elements(fps.len() as u64));
    group.bench_function("rational_from_fps_1024", |b| {
        b.iter(|| {
            let mut acc = 0u64;
            for &f in &fps {
                let r = Rational::from_fps(black_box(f));
                acc += u64::from(r.num) + u64::from(r.den);
            }
            black_box(acc)
        })
    });

    group.throughput(Throughput::Elements(3 * 256));
    group.bench_function("cicp_roundtrip_all_codes", |b| {
        b.iter(|| {
            let mut acc = 0u32;
            for code in 0..256u16 {
                let code = black_box(code);
                acc += u32::from(ColorPrimaries::from_cicp_u16(code).to_cicp_u16());
                acc += u32::from(TransferCharacteristics::from_cicp_u16(code).to_cicp_u16());
                acc += u32::from(MatrixCoefficients::from_cicp_u16(code).to_cicp_u16());
            }
            black_box(acc)
        })
    });

    let packet = EncodedPacket {
        stream_index: 0,
        data: (0..64 * 1024).map(|i| (i * 31 % 251) as u8).collect(),
        pts: 3003,
        dts: 1001,
        duration: 1001,
        is_keyframe: false,
    };
    group.throughput(Throughput::Bytes(packet.data.len() as u64));
    group.bench_function("encoded_packet_clone_64k", |b| {
        b.iter(|| black_box(black_box(&packet).clone()))
    });

    let (w, h) = (1280usize, 720usize);
    let frame = VideoFrame {
        width: w as u32,
        height: h as u32,
        pts: 0,
        duration: 1,
        color: ColorDescription::bt709_limited(),
        buffer: VideoFrameBuffer::CpuYuv420 {
            y: vec![16; w * h],
            u: vec![128; w * h / 4],
            v: vec![128; w * h / 4],
            y_stride: w,
            uv_stride: w / 2,
        },
    };
    group.throughput(Throughput::Bytes((w * h * 3 / 2) as u64));
    group.bench_function("video_frame_yuv420_720p_clone", |b| {
        b.iter(|| black_box(black_box(&frame).clone()))
    });

    group.finish();
}

criterion_group!(benches, media_core);
criterion_main!(benches);
