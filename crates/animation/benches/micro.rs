//! Micro-benchmarks for `rust-motion-animation`.
//!
//! Measures the per-frame animation primitives that every composition calls:
//! spring evaluation (plain, with duration stretching, and settle-time
//! measurement), multi-segment `interpolate` with a bezier easing, After
//! Effects style keyframe track evaluation, and CSS color interpolation.
//!
//! Run with:
//!
//! ```text
//! cargo bench -p rust-motion-animation --bench micro
//! ```

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_animation::{
    bezier, interpolate, interpolate_colors_range, measure_spring, spring, spring_with_options,
    ExtrapolateType, InterpolateOptions, Keyframe, KeyframeEase, KeyframeTrack, SpringConfig,
    SpringOptions,
};
use std::hint::black_box;

const FRAMES: u32 = 300;

fn varied_config(index: u32) -> SpringConfig {
    SpringConfig {
        damping: 6.0 + (index % 32) as f64 * 0.25,
        mass: 1.0 + (index % 4) as f64 * 0.1,
        stiffness: 80.0 + (index % 8) as f64 * 10.0,
        ..Default::default()
    }
}

fn benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("animation");

    // 300 sequential frames of the default spring (a 10 s clip at 30 fps).
    group.throughput(Throughput::Elements(FRAMES as u64));
    group.bench_function("spring_default_300_frames", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for frame in 0..FRAMES {
                acc += spring(black_box(frame), 30.0, SpringConfig::default());
            }
            acc
        })
    });

    // 300 springs with varied physics, stretched to 90 frames, fractional frames.
    let configs: Vec<SpringConfig> = (0..FRAMES).map(varied_config).collect();
    let options = SpringOptions {
        duration_in_frames: Some(90.0),
        delay: 4.0,
        ..Default::default()
    };
    group.bench_function("spring_with_options_varied_300", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for (i, config) in configs.iter().enumerate() {
                let frame = (i % 120) as f64 + 0.5;
                acc += spring_with_options(black_box(frame), 30.0, config.clone(), options.clone())
                    .unwrap();
            }
            acc
        })
    });

    // Settle-time measurement for 96 distinct configs. Cycling through more configs than the
    // 64-entry thread-local cache holds makes every call a miss, so this times the solver.
    let measure_configs: Vec<SpringConfig> = (0..96)
        .map(|i| SpringConfig {
            damping: 5.0 + i as f64 * 0.2,
            stiffness: 90.0 + (i % 7) as f64 * 15.0,
            ..Default::default()
        })
        .collect();
    group.throughput(Throughput::Elements(96));
    group.bench_function("measure_spring_96_configs_uncached", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for config in &measure_configs {
                acc += measure_spring(30.0, black_box(config), 0.005).unwrap();
            }
            acc
        })
    });

    // 8-point interpolate with a cubic-bezier easing, sampled at 1000 inputs.
    let input_range: Vec<f64> = (0..8).map(|i| i as f64 * 40.0).collect();
    let output_range: Vec<f64> = (0..8).map(|i| ((i * 37) % 11) as f64).collect();
    let easing = bezier(0.42, 0.0, 0.58, 1.0);
    group.throughput(Throughput::Elements(1000));
    group.bench_function("interpolate_8pt_bezier_1000", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for i in 0..1000 {
                let input = i as f64 * 0.3 - 10.0;
                acc += interpolate(
                    black_box(input),
                    &input_range,
                    &output_range,
                    InterpolateOptions {
                        easing: Some(&easing),
                        extrapolate_left: ExtrapolateType::Clamp,
                        extrapolate_right: ExtrapolateType::Extend,
                    },
                );
            }
            acc
        })
    });

    // 3D position track with 24 bezier keyframes, evaluated at 1000 frames.
    let mut track = KeyframeTrack::new([0.0f64; 3], 30.0);
    for i in 0..24 {
        let f = i as f64;
        let value = [f * 10.0, (f * 0.7).sin() * 100.0, (f * 13.0) % 50.0];
        let ease_in = KeyframeEase::new(f % 5.0, 33.0 + f);
        let ease_out = KeyframeEase::new(-(f % 3.0), 50.0);
        track.insert_keyframe(Keyframe::bezier(f * 12.0, value, ease_in, ease_out));
    }
    group.bench_function("keyframe_track_vec3_24kf_1000", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for i in 0..1000 {
                let v = track.evaluate(black_box(i as f64 * 0.29));
                acc += v[0] + v[1] + v[2];
            }
            acc
        })
    });

    // 4-stop CSS color interpolation (parse + lerp + format), 1000 inputs.
    let color_input = [0.0, 30.0, 60.0, 90.0];
    let colors = ["#000000", "#ff3366", "rgb(20, 200, 120)", "#ffffff"];
    group.bench_function("interpolate_colors_4stop_1000", |b| {
        b.iter(|| {
            let mut len = 0;
            for i in 0..1000 {
                len += interpolate_colors_range(black_box(i as f64 * 0.09), &color_input, &colors)
                    .len();
            }
            len
        })
    });

    group.finish();
}

criterion_group!(micro, benches);
criterion_main!(micro);
