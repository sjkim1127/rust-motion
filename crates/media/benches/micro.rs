//! Micro-benchmarks for `rust-motion-media`.
//!
//! Covers the per-frame audio visualisation and ducking helpers that run inside the render loop
//! (the file/probe based metadata functions need real media files and are not benchmarked).
//! Input is 30 seconds of deterministic synthetic stereo audio at 48 kHz held in an `AudioData`:
//!
//! - `visualize_audio`: windowed DFT spectrum, 64 bins, for one frame;
//! - `visualize_audio_waveform`: 128 averaged waveform bars over a 1 s window around one frame;
//! - `get_waveform_bars`: 512 bars over the whole 30 s clip (a timeline overview);
//! - `create_smooth_svg_path`: SVG path string for 512 points;
//! - `calculate_ducking_envelope`: 2000 overlapping / unsorted speech intervals over 1 hour.
//!
//! Run with: `cargo bench -p rust-motion-media --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_media::{
    calculate_ducking_envelope, create_smooth_svg_path, get_waveform_bars, visualize_audio,
    visualize_audio_waveform, AudioData, DuckingOptions, SpeechInterval,
    VisualizeAudioWaveformOptions, VisualizeFor, WaveformBarsOptions,
};

const RATE: u32 = 48_000;
const SECONDS: usize = 30;

fn audio() -> AudioData {
    let n = RATE as usize * SECONDS;
    let mut seed = 99u32;
    let channel = |detune: f32, seed: &mut u32| -> Vec<f32> {
        (0..n)
            .map(|i| {
                *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = ((*seed >> 8) as f32 / (1u32 << 24) as f32) - 0.5;
                let t = i as f32 / RATE as f32;
                let env = 0.5 + 0.5 * (std::f32::consts::TAU * 0.5 * t).sin();
                env * (0.4 * (std::f32::consts::TAU * 110.0 * detune * t).sin()
                    + 0.2 * (std::f32::consts::TAU * 2_200.0 * t).sin())
                    + 0.1 * noise
            })
            .collect()
    };
    let left = channel(1.0, &mut seed);
    let right = channel(1.01, &mut seed);
    AudioData {
        channel_waveforms: vec![left, right],
        sample_rate: RATE,
        duration_secs: SECONDS as f32,
    }
}

fn media(c: &mut Criterion) {
    let mut group = c.benchmark_group("media");
    let data = audio();

    group.throughput(Throughput::Elements(64));
    group.bench_function("visualize_audio_spectrum_64_bins", |b| {
        b.iter(|| {
            black_box(visualize_audio(
                black_box(&data),
                450,
                30.0,
                64,
                VisualizeFor::Music,
            ))
        })
    });

    let wave_opts = VisualizeAudioWaveformOptions {
        frame: 450,
        fps: 30.0,
        window_sec: 1.0,
        number_of_samples: 128,
        channel: 0,
        data_offset_sec: 0.0,
        normalize: true,
    };
    group.throughput(Throughput::Elements(RATE as u64));
    group.bench_function("visualize_audio_waveform_128_bars_1s", |b| {
        b.iter(|| black_box(visualize_audio_waveform(black_box(&data), &wave_opts)))
    });

    let bars_opts = WaveformBarsOptions {
        start_sec: 0.0,
        duration_sec: SECONDS as f32,
        number_of_samples: 512,
        channel: 1,
        output_range: "zero-to-one".to_owned(),
        normalize: true,
        data_offset_sec: 0.0,
    };
    group.throughput(Throughput::Elements((RATE as usize * SECONDS) as u64));
    group.bench_function("waveform_bars_512_over_30s", |b| {
        b.iter(|| black_box(get_waveform_bars(black_box(&data), &bars_opts)))
    });

    let points: Vec<f32> = (0..512)
        .map(|i| 0.5 + 0.45 * (i as f32 * 0.07).sin() * (i as f32 * 0.013).cos())
        .collect();
    group.throughput(Throughput::Elements(points.len() as u64));
    group.bench_function("smooth_svg_path_512_points", |b| {
        b.iter(|| black_box(create_smooth_svg_path(black_box(&points), 1920.0, 200.0)))
    });

    let mut seed = 5u32;
    let intervals: Vec<SpeechInterval> = (0..2000)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let start = f64::from(seed >> 8) / f64::from(1u32 << 24) * 3600.0;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let len = 0.2 + f64::from(seed >> 8) / f64::from(1u32 << 24) * 4.0;
            SpeechInterval::new(start, start + len)
        })
        .collect();
    let duck = DuckingOptions::default();
    group.throughput(Throughput::Elements(intervals.len() as u64));
    group.bench_function("ducking_envelope_2000_intervals", |b| {
        b.iter(|| {
            black_box(calculate_ducking_envelope(
                black_box(&intervals),
                3600.0,
                &duck,
            ))
        })
    });

    group.finish();
}

criterion_group!(benches, media);
criterion_main!(benches);
