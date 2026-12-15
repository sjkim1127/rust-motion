//! Micro-benchmarks for `rust-motion-media-hwaccel`.
//!
//! Nearly all of this crate is a thin FFI layer over Apple VideoToolbox, whose encode/decode
//! sessions need the platform media engine, so the video paths are deliberately not benchmarked
//! here (they would measure the OS/hardware, need macOS, and can be unavailable in CI sandboxes).
//! What runs everywhere without hardware is the capability probing used to pick a backend:
//! `is_videotoolbox_available`, `is_audiotoolbox_available` and `hardware_video_codecs`.
//!
//! On macOS only, the AudioToolbox AAC-LC encoder is also measured: it is an OS software codec
//! (no GPU / media-engine dependency), encoding one second of deterministic synthetic stereo
//! PCM at 48 kHz / 192 kbit/s per iteration, plus encoder construction.
//!
//! Run with: `cargo bench -p rust-motion-media-hwaccel --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_media_hwaccel::{
    hardware_video_codecs, is_audiotoolbox_available, is_videotoolbox_available,
};

fn media_hwaccel(c: &mut Criterion) {
    let mut group = c.benchmark_group("media-hwaccel");

    group.throughput(Throughput::Elements(1));
    group.bench_function("hardware_video_codecs", |b| {
        b.iter(|| black_box(hardware_video_codecs()))
    });

    group.bench_function("capability_probe", |b| {
        b.iter(|| {
            let vt = black_box(is_videotoolbox_available());
            let at = black_box(is_audiotoolbox_available());
            black_box((vt, at, if vt { hardware_video_codecs().len() } else { 0 }))
        })
    });

    #[cfg(target_os = "macos")]
    audiotoolbox(&mut group);

    group.finish();
}

#[cfg(target_os = "macos")]
fn audiotoolbox(group: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>) {
    use rust_motion_media_hwaccel::HardwareAacEncoder;

    const RATE: u32 = 48_000;
    // One second, rounded down to whole 1024-sample AAC frames.
    const FRAMES: usize = (RATE as usize / 1024) * 1024;

    let mut seed = 0x0bad_f00du32;
    let pcm: Vec<f32> = (0..FRAMES * 2)
        .map(|i| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = ((seed >> 8) as f32 / (1u32 << 24) as f32) - 0.5;
            let t = (i / 2) as f32 / RATE as f32;
            0.4 * (std::f32::consts::TAU * 330.0 * t).sin() + 0.05 * noise
        })
        .collect();

    let mut enc = HardwareAacEncoder::new(RATE, 2, 192_000).expect("AudioToolbox AAC encoder");
    group.throughput(Throughput::Elements(FRAMES as u64));
    group.bench_function("audiotoolbox_aac_encode_stereo_1s", |b| {
        b.iter(|| {
            let packets = enc
                .encode_interleaved_f32(black_box(&pcm))
                .expect("aligned pcm");
            black_box(packets.len())
        })
    });

    group.throughput(Throughput::Elements(1));
    group.bench_function("audiotoolbox_aac_encoder_new", |b| {
        b.iter(|| black_box(HardwareAacEncoder::new(RATE, 2, 192_000).is_ok()))
    });
}

criterion_group!(benches, media_hwaccel);
criterion_main!(benches);
