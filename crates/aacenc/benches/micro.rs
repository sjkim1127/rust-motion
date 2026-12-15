//! Micro-benchmarks for `rust-motion-aacenc`.
//!
//! Measures the AAC-LC encoder end to end (MDCT, quantisation, Huffman coding, rate control)
//! on one second of deterministic synthetic PCM (a few sine partials plus LCG noise) at 48 kHz,
//! for stereo (CPE with M/S) and mono (SCE), a low-bitrate stereo case that stresses the rate
//! loop, the end-of-stream flush, and encoder construction (MDCT tables).
//!
//! Run with: `cargo bench -p rust-motion-aacenc --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, BatchSize, Criterion, Throughput};
use rust_motion_aacenc::{AacEncoder, FRAME_SAMPLES};

const RATE: u32 = 48_000;
/// One second of audio, rounded down to whole AAC frames so the encoder never buffers a tail.
const FRAMES: usize = (RATE as usize / FRAME_SAMPLES) * FRAME_SAMPLES;

/// Interleaved test signal: a chord of sine partials plus low-level noise, per channel slightly
/// different so M/S stereo decisions are not trivial.
fn signal(channels: usize) -> Vec<f32> {
    let mut seed = 0x1234_5678u32;
    let mut out = Vec::with_capacity(FRAMES * channels);
    for i in 0..FRAMES {
        let t = i as f32 / RATE as f32;
        for c in 0..channels {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = ((seed >> 8) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0;
            let detune = 1.0 + c as f32 * 0.003;
            let s = 0.30 * (std::f32::consts::TAU * 220.0 * detune * t).sin()
                + 0.20 * (std::f32::consts::TAU * 1_330.0 * t).sin()
                + 0.10 * (std::f32::consts::TAU * 5_210.0 * detune * t).sin()
                + 0.05 * noise;
            out.push(s);
        }
    }
    out
}

fn aacenc(c: &mut Criterion) {
    let mut group = c.benchmark_group("aacenc");

    let stereo = signal(2);
    let mono = signal(1);

    group.throughput(Throughput::Elements(FRAMES as u64));
    for (name, pcm, channels, bitrate) in [
        ("encode_stereo_192k_1s", &stereo, 2u16, 192_000u32),
        ("encode_stereo_64k_1s", &stereo, 2, 64_000),
        ("encode_mono_96k_1s", &mono, 1, 96_000),
    ] {
        let mut enc = AacEncoder::new(RATE, channels, bitrate).expect("valid encoder config");
        group.bench_function(name, |b| {
            b.iter(|| {
                let packets = enc
                    .encode_interleaved_f32(black_box(pcm))
                    .expect("aligned pcm");
                black_box(packets.len())
            })
        });
    }

    // Flush of a partial frame: zero padding plus the extra overlap block.
    let tail = &stereo[..(FRAME_SAMPLES / 2) * 2];
    group.throughput(Throughput::Elements(2 * FRAME_SAMPLES as u64));
    group.bench_function("flush_partial_frame_stereo", |b| {
        b.iter_batched(
            || {
                let mut enc = AacEncoder::new(RATE, 2, 192_000).expect("valid encoder config");
                enc.encode_interleaved_f32(tail).expect("aligned pcm");
                enc
            },
            |mut enc| black_box(enc.flush().expect("flush").len()),
            BatchSize::SmallInput,
        )
    });

    group.throughput(Throughput::Elements(1));
    group.bench_function("new_encoder_stereo", |b| {
        b.iter(|| black_box(AacEncoder::new(black_box(RATE), 2, 192_000).is_ok()))
    });

    group.finish();
}

criterion_group!(benches, aacenc);
criterion_main!(benches);
