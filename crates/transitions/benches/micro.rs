//! Micro-benchmarks for `rust-motion-transitions`.
//!
//! Measures the per-frame cost of transition presentations: entering/exiting
//! visual evaluation for every presentation, SVG clip-path generation for the
//! clock, angled linear and iris wipes, spring/eased timing curves, and the
//! scene-emitter wrappers walked across a whole transition at 1080p.
//!
//! Run with:
//!
//! ```text
//! cargo bench -p rust-motion-transitions --bench micro
//! ```

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_composition::{
    NativeCompositionContext, SceneEmitter, SceneFrameContext, SceneRect,
};
use rust_motion_rasterizer::{Color, Scene};
use rust_motion_transitions::{
    ease_in_out_cubic, ClockWipe, Dissolve, FadePresentation, Flip, FlipDirection, Iris,
    LinearTiming, LinearWipe, SceneClockWipe, SceneDissolve, SceneFade, SceneFlip, SceneIris,
    SceneLinearWipe, SceneSlide, SceneZoom, SlideDirection, SlidePresentation, SpringTiming,
    TransitionContext, TransitionPresentation, TransitionTiming, WipeDirection, Zoom, ZoomMode,
};
use serde_json::Value;
use std::hint::black_box;

const STEPS: u32 = 60;
const W: f32 = 1920.0;
const H: f32 = 1080.0;

fn benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("transitions");

    // All 8 presentations, entering + exiting, at 60 progress steps each.
    let presentations: Vec<Box<dyn TransitionPresentation>> = vec![
        Box::new(FadePresentation::default()),
        Box::new(SlidePresentation::new(SlideDirection::FromLeft)),
        Box::new(Flip::new(FlipDirection::FromTop)),
        Box::new(Zoom::new(ZoomMode::InOut)),
        Box::new(Dissolve::new()),
        Box::new(Iris::new()),
        Box::new(ClockWipe::new()),
        Box::new(LinearWipe::new(WipeDirection::FromTopLeft)),
    ];
    let contexts: Vec<TransitionContext> = (0..STEPS)
        .map(|f| TransitionContext::new(f as f32 / (STEPS - 1) as f32, W, H, f, STEPS))
        .collect();
    group.throughput(Throughput::Elements(
        (presentations.len() as u32 * STEPS) as u64,
    ));
    group.bench_function("presentations_8x60_enter_exit", |b| {
        b.iter(|| {
            let mut opacity = 0.0f32;
            for p in &presentations {
                for ctx in &contexts {
                    opacity += p.render_entering(black_box(ctx)).opacity;
                    opacity += p.render_exiting(black_box(ctx)).opacity;
                }
            }
            opacity
        })
    });

    // SVG clip-path strings for three wipe shapes at 60 progress steps.
    let clock = ClockWipe::new().start_angle(45.0).counter_clockwise(true);
    let wipe = LinearWipe::new(WipeDirection::FromBottomRight).with_angle(0.3);
    let iris = Iris::new();
    group.throughput(Throughput::Elements((3 * STEPS) as u64));
    group.bench_function("clip_paths_clock_linear_iris_60", |b| {
        b.iter(|| {
            let mut len = 0;
            for f in 0..STEPS {
                let p = black_box(f as f32 / (STEPS - 1) as f32);
                len += clock.build_clip_path(W, H, p).len();
                len += wipe.build_clip_path(W, H, p).len();
                len += iris.build_clip_path(W, H, p).len();
            }
            len
        })
    });

    // Timing curves: spring timing (stretched to 60 frames) and eased linear timing.
    let spring = SpringTiming::new(30.0, STEPS);
    let linear = LinearTiming::new(STEPS).with_easing(ease_in_out_cubic);
    group.throughput(Throughput::Elements((2 * (STEPS + 1)) as u64));
    group.bench_function("timing_spring_and_eased_60", |b| {
        b.iter(|| {
            let mut acc = 0.0f32;
            for f in 0..=STEPS {
                acc += spring.progress(black_box(f));
                acc += linear.progress(black_box(f));
            }
            acc
        })
    });

    // 8 scene-emitter wrappers around a full-frame rect, emitted for 30 frames each.
    let rect = || SceneRect::new(0.0, 0.0, W, H, Color::rgb(30, 120, 220));
    let emitters: Vec<Box<dyn SceneEmitter>> = vec![
        Box::new(SceneFade::new(rect()).with_enter_duration(30)),
        Box::new(SceneSlide::new(rect())),
        Box::new(SceneFlip::new(rect()).with_duration(30)),
        Box::new(SceneZoom::new(rect())),
        Box::new(SceneDissolve::new(rect()).with_duration(30)),
        Box::new(SceneIris::new(rect()).with_duration(30)),
        Box::new(SceneClockWipe::new(rect()).with_duration(30)),
        Box::new(SceneLinearWipe::new(rect()).with_duration(30)),
    ];
    let comp = NativeCompositionContext {
        width: W as u32,
        height: H as u32,
        fps: 30.0,
        duration_in_frames: 120,
    };
    let props = Value::Null;
    group.throughput(Throughput::Elements((emitters.len() * 30) as u64));
    group.bench_function("scene_emitters_8x30_frames", |b| {
        b.iter(|| {
            let mut nodes = 0;
            for e in &emitters {
                for frame in 0..30 {
                    let mut scene = Scene::new();
                    e.emit(SceneFrameContext::new(frame, comp), &props, &mut scene)
                        .unwrap();
                    nodes += scene.nodes.len();
                }
            }
            nodes
        })
    });

    group.finish();
}

criterion_group!(micro, benches);
criterion_main!(micro);
