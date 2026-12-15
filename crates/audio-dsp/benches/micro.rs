//! Micro-benchmarks for `rust-motion-audio-dsp`.
//!
//! Measures the real-time audio paths on one second of synthetic 48 kHz
//! stereo (a two-tone signal with a little deterministic noise), processed in
//! 512-frame blocks as a playback engine would: a 6-band parametric EQ,
//! compressor and reverb effects from the registry, the BS.1770 loudness meter with true
//! peak, streaming 44.1 kHz -> 48 kHz resampling, and a 4096-point FFT
//! forward + inverse pair.
//!
//! Run with:
//!
//! ```text
//! cargo bench -p rust-motion-audio-dsp --bench micro
//! ```

use criterion::{criterion_group, criterion_main, BatchSize, Criterion, Throughput};
use rust_motion_audio_dsp::fft::Fft;
use rust_motion_audio_dsp::resample::StreamResampler;
use rust_motion_audio_dsp::{create_effect, LoudnessMeter};
use std::hint::black_box;

const SR: u32 = 48_000;
const BLOCK: usize = 512;

/// One channel: two tones plus xorshift noise, amplitude about -6 dBFS.
fn channel(n: usize, f1: f64, f2: f64, seed: u64) -> Vec<f32> {
    let mut s = seed | 1;
    (0..n)
        .map(|i| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            let noise = ((s >> 40) as f64 / (1u64 << 24) as f64 - 0.5) * 0.02;
            let t = i as f64 / SR as f64;
            (0.3 * (std::f64::consts::TAU * f1 * t).sin()
                + 0.2 * (std::f64::consts::TAU * f2 * t).sin()
                + noise) as f32
        })
        .collect()
}

fn stereo(n: usize) -> [Vec<f32>; 2] {
    [
        channel(n, 220.0, 3_100.0, 7),
        channel(n, 330.0, 5_200.0, 11),
    ]
}

fn benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("audio_dsp");
    let n = SR as usize;
    let input = stereo(n);
    group.throughput(Throughput::Elements(n as u64));

    // Registry effects on 1 s of stereo in 512-frame blocks (state carries across iterations).
    let effects: [(&str, &[(&str, f32)]); 3] = [
        // Non-zero gains on the 6 default-enabled bands: the flat default takes a bypass path.
        (
            "parametric_eq",
            &[
                ("b2.gain", 3.0),
                ("b3.gain", 4.0),
                ("b4.gain", -2.0),
                ("b5.gain", -6.0),
                ("b6.gain", 2.5),
                ("b7.gain", -3.0),
            ],
        ),
        ("compressor", &[("threshold", -24.0), ("ratio", 4.0)]),
        ("reverb", &[]),
    ];
    for (id, params) in effects {
        let mut fx = create_effect(id, SR as f32, 2).unwrap();
        for (p, v) in params {
            assert!(fx.set_param(p, *v), "unknown parameter {p}");
        }
        group.bench_function(format!("effect_{id}_1s_stereo"), |b| {
            b.iter_batched(
                || input.clone(),
                |[mut l, mut r]| {
                    for (lb, rb) in l.chunks_mut(BLOCK).zip(r.chunks_mut(BLOCK)) {
                        fx.process(&mut [lb, rb]);
                    }
                    (l, r)
                },
                BatchSize::LargeInput,
            )
        });
    }

    // Momentary/short-term/integrated loudness plus 4x true-peak over 1 s of stereo.
    group.bench_function("loudness_meter_1s_stereo", |b| {
        let mut meter = LoudnessMeter::new(SR as f64, 2);
        b.iter(|| {
            for (l, r) in input[0].chunks(BLOCK).zip(input[1].chunks(BLOCK)) {
                meter.process(&[l, r]);
            }
            meter.true_peak()
        })
    });

    // Streaming 44.1 kHz -> 48 kHz conversion producing 1 s of stereo output.
    let source = stereo(44_100 + BLOCK * 2);
    group.bench_function("resample_44k1_to_48k_1s_stereo", |b| {
        b.iter(|| {
            let mut rs = StreamResampler::new(44_100, SR);
            let mut frames = 0;
            for start in (0..n).step_by(BLOCK) {
                let out = rs.process(start as i64, BLOCK.min(n - start), |from, len| {
                    source
                        .iter()
                        .map(|ch| {
                            (0..len)
                                .map(|i| {
                                    let k = from + i as i64;
                                    if k < 0 {
                                        0.0
                                    } else {
                                        ch.get(k as usize).copied().unwrap_or(0.0)
                                    }
                                })
                                .collect()
                        })
                        .collect()
                });
                frames += out[0].len();
            }
            frames
        })
    });

    // 4096-point complex FFT forward + inverse.
    let fft = Fft::new(4096);
    let re0 = channel(4096, 440.0, 2_000.0, 3);
    group.throughput(Throughput::Elements(4096));
    group.bench_function("fft_4096_forward_inverse", |b| {
        let (mut re, mut im) = (re0.clone(), vec![0.0f32; 4096]);
        b.iter(|| {
            re.copy_from_slice(&re0);
            im.iter_mut().for_each(|v| *v = 0.0);
            fft.forward(black_box(&mut re), &mut im);
            fft.inverse(&mut re, &mut im);
            re[1]
        })
    });

    group.finish();
}

criterion_group!(micro, benches);
criterion_main!(micro);
