//! Micro-benchmarks for the Rust side of the TypeScript/Node.js bridge.
//!
//! Measured: the JSON command dispatcher `process_json_command` (parse, evaluate, serialize)
//! for the animation commands the Node package calls per frame, the direct `evaluate_*`
//! helpers over a frame sweep, and building the composition list. No Node.js is involved;
//! the C ABI entry point only wraps `process_json_command`.
//!
//! Not measured: `render_media`/`render_still`, which encode files to disk.
//!
//! Run:
//!   cargo bench -p rust-motion-ts --bench micro
//!
//! Smoke check (each benchmark runs once, no timing):
//!   cargo bench -p rust-motion-ts --bench micro -- --test

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use rust_motion_ts::{
    evaluate_interpolate, evaluate_spring, list_available_compositions, process_json_command,
    ExtrapolateMode, InterpolateRequest, SpringConfigRequest, SpringRequest,
};

fn bench_ts(c: &mut Criterion) {
    let mut group = c.benchmark_group("ts");

    // One JSON request per command, as the Node side sends them.
    let commands = [
        (
            "interpolate",
            r#"{"command":"interpolate","params":{"input":42.0,"input_range":[0,30,60,90],"output_range":[0,1,0.25,1],"extrapolate_right":"clamp","easing_bezier":[0.25,0.1,0.25,1.0]}}"#,
        ),
        (
            "spring",
            r#"{"command":"spring","params":{"frame":17,"fps":30,"config":{"damping":12,"stiffness":120},"from":0,"to":1}}"#,
        ),
        (
            "measure_spring",
            r#"{"command":"measure_spring","params":{"fps":30,"config":{"damping":10,"mass":1,"stiffness":100}}}"#,
        ),
        (
            "interpolate_colors",
            r##"{"command":"interpolate_colors","params":{"input":0.4,"input_range":[0,0.5,1],"output_range":["#ff0000","rgba(0,255,0,0.5)","#0000ff"]}}"##,
        ),
        (
            "random",
            r#"{"command":"random","params":{"seed":"particle-17"}}"#,
        ),
    ];
    for (name, json) in commands {
        assert!(
            process_json_command(json).contains("\"success\":true"),
            "{name} command failed"
        );
        group.throughput(Throughput::Bytes(json.len() as u64));
        group.bench_with_input(BenchmarkId::new("json_command", name), json, |b, json| {
            b.iter(|| process_json_command(black_box(json)))
        });
    }

    // interpolate with bezier easing over a 1000-sample sweep, without JSON.
    let samples = 1_000u64;
    let mut request = InterpolateRequest {
        input: 0.0,
        input_range: vec![0.0, 30.0, 60.0, 90.0],
        output_range: vec![0.0, 1.0, 0.25, 1.0],
        extrapolate_left: Some(ExtrapolateMode::Clamp),
        extrapolate_right: Some(ExtrapolateMode::Extend),
        easing_bezier: Some([0.42, 0.0, 0.58, 1.0]),
    };
    group.throughput(Throughput::Elements(samples));
    group.bench_function("evaluate_interpolate_bezier_1000", |b| {
        b.iter(|| {
            let mut sum = 0.0;
            for i in 0..samples {
                request.input = i as f64 * 0.1;
                sum += evaluate_interpolate(black_box(&request));
            }
            sum
        })
    });

    // spring for every frame of a 4 s, 30 fps animation.
    let frames = 120u64;
    let mut spring = SpringRequest {
        frame: 0.0,
        fps: 30.0,
        config: Some(SpringConfigRequest {
            damping: Some(10.0),
            mass: Some(1.0),
            stiffness: Some(100.0),
            overshoot_clamping: Some(false),
        }),
        from: Some(0.0),
        to: Some(1.0),
        delay: Some(5.0),
        duration_in_frames: None,
        duration_rest_threshold: None,
        reverse: None,
    };
    group.throughput(Throughput::Elements(frames));
    group.bench_function("evaluate_spring_120_frames", |b| {
        b.iter(|| {
            let mut sum = 0.0;
            for frame in 0..frames {
                spring.frame = frame as f64;
                sum += evaluate_spring(black_box(&spring)).expect("spring");
            }
            sum
        })
    });

    // Builds the built-in registry and its metadata list.
    group.throughput(Throughput::Elements(1));
    group.bench_function("list_available_compositions", |b| {
        b.iter(list_available_compositions)
    });

    group.finish();
}

criterion_group!(benches, bench_ts);
criterion_main!(benches);
