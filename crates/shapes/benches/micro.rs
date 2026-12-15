//! Micro-benchmarks for `rust-motion-shapes`.
//!
//! Shapes are regenerated every frame when their parameters animate, so this measures the
//! generators themselves (path-string building): a high-point star, a pie sweep over 360 frames,
//! one of each primitive, a 20-line rounded text box, and emitting 100 positioned, coloured
//! shapes into a native `Scene` (path clone plus CSS colour parsing).
//!
//! Run with: `cargo bench -p rust-motion-shapes --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_composition::{NativeCompositionContext, SceneEmitter, SceneFrameContext};
use rust_motion_rasterizer::Scene;
use rust_motion_shapes::{
    make_arrow, make_callout, make_circle, make_ellipse, make_heart, make_pie, make_polygon,
    make_rect, make_rounded_text_box, make_spark, make_star, make_triangle, CalloutDirection,
    RoundedTextBoxOptions, SceneShape, TextAlign, TextLineDimension,
};
use serde_json::Value;

fn shapes(c: &mut Criterion) {
    let mut group = c.benchmark_group("shapes");

    group.throughput(Throughput::Elements(1));
    group.bench_function("star_500_points", |b| {
        b.iter(|| black_box(make_star(black_box(500), 80.0, 200.0)))
    });

    const FRAMES: usize = 360;
    group.throughput(Throughput::Elements(FRAMES as u64));
    group.bench_function("pie_sweep_360_frames", |b| {
        b.iter(|| {
            let mut len = 0;
            for f in 0..FRAMES {
                let p = f as f64 / (FRAMES - 1) as f64;
                len += make_pie(120.0, black_box(p), true, false, 0.3).path.len();
            }
            black_box(len)
        })
    });

    group.throughput(Throughput::Elements(12));
    group.bench_function("all_primitives", |b| {
        b.iter(|| {
            let s = black_box(1.0);
            let mut len = 0;
            len += make_arrow(200.0 * s, 30.0).0.len();
            len += make_callout(240.0 * s, 120.0, 30.0, CalloutDirection::Down)
                .path
                .len();
            len += make_circle(100.0 * s).0.len();
            len += make_ellipse(120.0 * s, 80.0).path.len();
            len += make_heart(160.0 * s, 150.0).path.len();
            len += make_pie(100.0 * s, 0.65, true, false, 0.0).path.len();
            len += make_polygon(9, 100.0 * s).0.len();
            len += make_rect(240.0 * s, 160.0, 24.0).0.len();
            len += make_spark(160.0 * s, 160.0, 0.5, 4.0).path.len();
            len += make_star(5, 50.0 * s, 100.0).0.len();
            len += make_triangle(180.0 * s).0.len();
            len += make_rect(240.0 * s, 160.0, 0.0).0.len();
            black_box(len)
        })
    });

    let lines: Vec<TextLineDimension> = (0..20)
        .map(|i| TextLineDimension::new(180.0 + ((i * 37) % 11) as f32 * 25.0, 36.0))
        .collect();
    let options = RoundedTextBoxOptions {
        padding_x: 12.0,
        padding_y: 6.0,
        border_radius: 10.0,
        align: TextAlign::Center,
    };
    group.throughput(Throughput::Elements(lines.len() as u64));
    group.bench_function("rounded_text_box_20_lines", |b| {
        b.iter(|| black_box(make_rounded_text_box(black_box(&lines), &options)))
    });

    let fills = ["#ff3366", "rgb(20, 140, 220)", "rgba(0,0,0,0.5)", "white"];
    let scene_shapes: Vec<SceneShape> = (0..100)
        .map(|i| {
            let base = match i % 4 {
                0 => SceneShape::star(6, 20.0, 45.0),
                1 => SceneShape::rect(80.0, 50.0, 8.0),
                2 => SceneShape::heart(60.0, 60.0),
                _ => SceneShape::pie(40.0, 0.7, true, false, 0.0),
            };
            base.at((i % 10) as f32 * 96.0, (i / 10) as f32 * 54.0)
                .with_fill(fills[i % fills.len()])
                .with_stroke("#000000", 2.0)
        })
        .collect();
    let context = SceneFrameContext::new(
        0,
        NativeCompositionContext {
            width: 960,
            height: 540,
            fps: 30.0,
            duration_in_frames: 1,
        },
    );
    group.throughput(Throughput::Elements(scene_shapes.len() as u64));
    group.bench_function("scene_emit_100_shapes", |b| {
        b.iter(|| {
            let mut scene = Scene::new();
            for s in &scene_shapes {
                s.emit(context, &Value::Null, &mut scene)
                    .expect("shape colours parse");
            }
            black_box(scene)
        })
    });

    group.finish();
}

criterion_group!(benches, shapes);
criterion_main!(benches);
