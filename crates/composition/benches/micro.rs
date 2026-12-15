//! Micro-benchmarks for `rust-motion-composition`.
//!
//! Measures the per-frame scene-building work that runs before rasterization:
//! rendering every built-in composition at one frame, rendering 60 frames of
//! the `SpringRects` template, Taffy flexbox and grid layout, a transition
//! series walked across its whole timeline, and SMPTE timecode format/parse.
//!
//! Run with:
//!
//! ```text
//! cargo bench -p rust-motion-composition --bench micro
//! ```

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_composition::layout::prelude::*;
use rust_motion_composition::{
    built_in_registry, format_timecode_frames, parse_timecode, FrameRate, NativeCompositionContext,
    SceneEmitter, SceneFrameContext, SceneRect, SceneTransitionSeries, TransitionKind,
    TransitionTiming,
};
use rust_motion_rasterizer::{Color, Scene, SceneNode};
use serde_json::Value;
use std::hint::black_box;

fn context(duration_in_frames: u32) -> NativeCompositionContext {
    NativeCompositionContext {
        width: 1920,
        height: 1080,
        fps: 30.0,
        duration_in_frames,
    }
}

fn rect(w: f32, h: f32, i: u32) -> SceneNode {
    SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w,
        h,
        fill: Color::rgb((i * 7 % 256) as u8, 120, 200),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 4.0,
    }
}

fn benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("composition");
    let registry = built_in_registry();
    let ctx = context(300);
    let props = Value::Null;

    // Every built-in composition, prepared once, rendered at frame 150 of 300.
    // `NamedTimeEventsDemo` is skipped: it needs a project time-event schedule.
    let ids = registry.ids();
    let prepared: Vec<_> = ids
        .iter()
        .filter(|id| **id != "NamedTimeEventsDemo")
        .map(|id| registry.get(id).unwrap().prepare(&props, ctx).unwrap())
        .collect();
    group.throughput(Throughput::Elements(prepared.len() as u64));
    group.bench_function("builtins_render_one_frame_each", |b| {
        b.iter(|| {
            let mut nodes = 0;
            for p in &prepared {
                nodes += p.render(black_box(150)).unwrap().nodes.len();
            }
            nodes
        })
    });

    // 60 consecutive frames of SpringRects (33 nodes, 32 springs per frame).
    let spring_rects = registry
        .get("SpringRects")
        .unwrap()
        .prepare(&props, ctx)
        .unwrap();
    group.throughput(Throughput::Elements(60));
    group.bench_function("spring_rects_60_frames", |b| {
        b.iter(|| {
            let mut nodes = 0;
            for frame in 0..60 {
                nodes += spring_rects.render(black_box(frame)).unwrap().nodes.len();
            }
            nodes
        })
    });

    // Wrapping flex row of 64 fixed-size boxes inside a 1920x1080 container.
    let mut flex = SceneFlex::row(12.0, JustifyContent::SPACE_BETWEEN, AlignItems::CENTER)
        .size(1920.0, 1080.0)
        .padding(24.0)
        .flex_wrap(FlexWrap::Wrap);
    for i in 0..64 {
        flex.push_node(rect(100.0 + (i % 5) as f32 * 20.0, 80.0, i), None);
    }
    group.throughput(Throughput::Elements(64));
    group.bench_function("flex_wrap_64_children", |b| {
        b.iter(|| {
            let mut scene = Scene::new();
            flex.compute_and_emit(1920.0, 1080.0, &mut scene).unwrap();
            scene
        })
    });

    // 4 nested 4-column grids of 12 cells each inside an outer 2-column grid.
    let mut outer = SceneGrid::columns(2, 16.0)
        .size(1920.0, 1080.0)
        .padding(16.0);
    for g in 0..4 {
        let mut inner = SceneGrid::columns(4, 8.0).padding(8.0);
        for i in 0..12 {
            inner.push_node(rect(120.0, 90.0, g * 12 + i), None);
        }
        outer.push_nested(inner);
    }
    group.throughput(Throughput::Elements(48));
    group.bench_function("nested_grid_4x12_cells", |b| {
        b.iter(|| {
            let mut scene = Scene::new();
            outer.compute_and_emit(1920.0, 1080.0, &mut scene).unwrap();
            scene
        })
    });

    // 6-clip transition series (5 transitions) emitted at every frame of its timeline.
    let kinds = [
        TransitionKind::Fade,
        TransitionKind::SlideLeft,
        TransitionKind::Zoom,
        TransitionKind::ClockWipe,
        TransitionKind::Iris,
    ];
    let mut series = SceneTransitionSeries::new();
    for i in 0..6u32 {
        series = series.clip(
            60,
            SceneRect::new(0.0, 0.0, 1920.0, 1080.0, Color::rgb(40 * i as u8, 90, 160)),
        );
        if let Some(kind) = kinds.get(i as usize) {
            series = series.transition(*kind, TransitionTiming::new(15));
        }
    }
    let total = series.duration_in_frames();
    let series_ctx = context(total);
    group.throughput(Throughput::Elements(total as u64));
    group.bench_function("transition_series_6_clips_all_frames", |b| {
        b.iter(|| {
            let mut nodes = 0;
            for frame in 0..total {
                let mut scene = Scene::new();
                series
                    .emit(
                        SceneFrameContext::new(frame, series_ctx),
                        &props,
                        &mut scene,
                    )
                    .unwrap();
                nodes += scene.nodes.len();
            }
            nodes
        })
    });

    // Drop-frame 29.97 timecode format + parse round trip for 1000 frames.
    let rate = FrameRate::new(30000, 1001);
    group.throughput(Throughput::Elements(1000));
    group.bench_function("timecode_df_format_parse_1000", |b| {
        b.iter(|| {
            let mut acc = 0i64;
            for i in 0..1000i64 {
                let tc = format_timecode_frames(black_box(i * 97), rate, true);
                acc += parse_timecode(&tc, rate, true, 0).unwrap();
            }
            acc
        })
    });

    group.finish();
}

criterion_group!(micro, benches);
criterion_main!(micro);
