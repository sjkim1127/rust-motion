//! Micro-benchmarks for `rust-motion-renderer`.
//!
//! Measures the pure-Rust output path: MP4 muxing of 300 pre-encoded H.264
//! access units (with and without `faststart`), and the built-in
//! `encode_h264_pure_rust` pipeline (PNG decode, RGBA -> YUV 4:2:0, H.264
//! encode, MP4 mux, file write) on 8 small synthetic frames. The frames and
//! output live under Cargo's per-target temporary directory
//! (`CARGO_TARGET_TMPDIR`); no external program or network is used.
//!
//! Run with:
//!
//! ```text
//! cargo bench -p rust-motion-renderer --bench micro
//! ```

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_renderer::encode::encode_h264_pure_rust;
use rust_motion_renderer::mp4::{mux, Mp4Params, Sample};
use rust_motion_renderer::EncodeConfig;
use std::hint::black_box;
use std::path::PathBuf;

const FRAMES: u32 = 8;
const W: u32 = 320;
const H: u32 = 180;

/// 300 synthetic length-prefixed access units: a 24 KB keyframe every 30, 3 KB P-frames.
fn samples() -> Vec<Sample> {
    (0..300)
        .map(|i| {
            let keyframe = i % 30 == 0;
            let len = if keyframe { 24_000 } else { 3_000 };
            let mut data = ((len - 4) as u32).to_be_bytes().to_vec();
            data.extend((0..len - 4).map(|j| ((i * 31 + j) % 251) as u8));
            Sample { data, keyframe }
        })
        .collect()
}

/// Writes `FRAMES` moving-gradient PNGs into a fresh directory and returns it.
fn frames_dir() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("renderer-micro-bench");
    let frames = dir.join("frames");
    let _ = std::fs::remove_dir_all(&frames);
    std::fs::create_dir_all(&frames).unwrap();
    for f in 0..FRAMES {
        let img = image::RgbaImage::from_fn(W, H, |x, y| {
            image::Rgba([
                ((x + f * 8) % 256) as u8,
                ((y * 2 + f * 4) % 256) as u8,
                ((x + y) / 2 % 256) as u8,
                255,
            ])
        });
        img.save(frames.join(format!("frame_{f:06}.png"))).unwrap();
    }
    dir
}

fn benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("renderer");

    // In-memory MP4 mux of 300 access units (~1.1 MB), moov after and before mdat.
    let samples = samples();
    let bytes: usize = samples.iter().map(|s| s.data.len()).sum();
    let avcc = [1u8, 100, 0, 30, 0xFF, 0xE1];
    group.throughput(Throughput::Bytes(bytes as u64));
    for faststart in [false, true] {
        let params = Mp4Params {
            width: 1920,
            height: 1080,
            fps_num: 30,
            fps_den: 1,
            avcc: &avcc,
            faststart,
        };
        let name = if faststart {
            "mp4_mux_300_samples_faststart"
        } else {
            "mp4_mux_300_samples"
        };
        group.bench_function(name, |b| {
            b.iter(|| mux(black_box(&params), &samples).unwrap())
        });
    }

    // Full pure-Rust encode of 8 PNG frames at 320x180 into an MP4 file.
    let dir = frames_dir();
    let config =
        EncodeConfig::h264(dir.join("frames"), dir.join("out.mp4"), 30.0).with_preset("ultrafast");
    group.throughput(Throughput::Elements(FRAMES as u64));
    group.bench_function("encode_h264_pure_rust_8_frames_320x180", |b| {
        b.iter(|| encode_h264_pure_rust(black_box(&config)).unwrap())
    });

    group.finish();
}

criterion_group!(micro, benches);
criterion_main!(micro);
