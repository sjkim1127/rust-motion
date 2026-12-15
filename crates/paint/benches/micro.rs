//! Micro-benchmarks for `rust-motion-paint`.
//!
//! Measures the brush engine on a 1024x1024 RGBA8 layer with a deterministic 200-point S-curve
//! stroke: one-shot stroke rendering with a hard round brush, dab generation plus coverage
//! accumulation for a textured, scattered, jittered brush, compositing an accumulated stroke onto
//! the layer, interactive painting in 16-point chunks (push + dirty-tile composite), lazy-mouse
//! smoothing of a jittery 2000-point input, and a smudge stroke through `apply_dab_stroke`.
//!
//! Run with: `cargo bench -p rust-motion-paint --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, BatchSize, Criterion, Throughput};
use rust_motion_color::PixelFormat;
use rust_motion_geom::Rect;
use rust_motion_paint::retouch::{alpha_index, apply_dab_stroke, stroke_coverage, Smudge};
use rust_motion_paint::{
    render_stroke, BrushSettings, Dynamic, Scattering, ShapeDynamics, Smoothing, Stroke,
    StrokePoint, StrokeRenderer, Texture,
};
use rust_motion_raster::{from_rgba, Surface};

const SIZE: i32 = 1024;

/// A fully materialised 1024x1024 RGBA8 layer with a two-tone gradient.
fn layer() -> Surface {
    let fmt = PixelFormat::RGBA8;
    let mut s = Surface::new(fmt);
    let tile = 64;
    for ty in (0..SIZE).step_by(tile) {
        for tx in (0..SIZE).step_by(tile) {
            let r = tx as f32 / SIZE as f32;
            let g = ty as f32 / SIZE as f32;
            s.fill_rect(
                Rect::new(tx, ty, tx + tile as i32, ty + tile as i32),
                &from_rgba(&fmt, [0.3 + 0.5 * r, 0.6 - 0.3 * g, 0.5, 1.0]),
            );
        }
    }
    s
}

/// `n` points along an S-curve across the layer with varying pressure, 8 ms apart.
fn s_curve(n: usize) -> Vec<StrokePoint> {
    (0..n)
        .map(|i| {
            let t = i as f64 / (n - 1) as f64;
            StrokePoint {
                time: i as f64 * 8.0,
                ..StrokePoint::new(
                    100.0 + t * 824.0,
                    512.0 + (t * 9.0).sin() * 300.0,
                    0.5 + 0.5 * (t * 20.0).sin().abs() as f32,
                )
            }
        })
        .collect()
}

fn hard_round() -> BrushSettings {
    BrushSettings {
        size: 40.0,
        hardness: 1.0,
        spacing: 0.25,
        color: [0.1, 0.2, 0.8, 1.0],
        seed: 1,
        ..Default::default()
    }
}

fn textured_scattered() -> BrushSettings {
    BrushSettings {
        size: 80.0,
        hardness: 0.5,
        spacing: 0.25,
        pressure_size: false,
        seed: 1,
        shape_dynamics: ShapeDynamics {
            enabled: true,
            size: Dynamic::jitter(0.3),
            angle: Dynamic::jitter(1.0),
            ..Default::default()
        },
        scattering: Scattering {
            enabled: true,
            scatter: Dynamic::jitter(1.0),
            both_axes: true,
            count: 2,
            ..Default::default()
        },
        texture: Texture {
            enabled: true,
            depth: 0.7,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn paint(c: &mut Criterion) {
    let mut group = c.benchmark_group("paint");
    let base = layer();
    let pts = s_curve(200);
    group.throughput(Throughput::Elements(pts.len() as u64));

    let hard = hard_round();
    group.bench_function("render_stroke_hard_round_40px", |b| {
        b.iter_batched_ref(
            || base.clone(),
            |target| black_box(render_stroke(target, &hard, &pts, None, false, 1.0)),
            BatchSize::LargeInput,
        )
    });

    let textured = Stroke {
        brush: textured_scattered(),
        points: pts.clone(),
    };
    group.bench_function("stroke_coverage_textured_scattered_80px", |b| {
        b.iter(|| black_box(stroke_coverage(black_box(&textured))))
    });

    let mut accumulated = StrokeRenderer::new(&textured.brush, Some(PixelFormat::RGBA8), 1.0);
    accumulated.push(&pts);
    accumulated.finish();
    group.bench_function("composite_textured_stroke_all_tiles", |b| {
        b.iter_batched_ref(
            || base.clone(),
            |target| black_box(accumulated.composite(&base, target, None, false, true)),
            BatchSize::LargeInput,
        )
    });

    group.bench_function("interactive_16pt_chunks_push_composite", |b| {
        b.iter_batched_ref(
            || base.clone(),
            |target| {
                let mut r = StrokeRenderer::new(&textured.brush, Some(PixelFormat::RGBA8), 1.0);
                for chunk in pts.chunks(16) {
                    r.push(chunk);
                    r.composite(&base, target, None, false, false);
                }
                r.finish();
                black_box(r.composite(&base, target, None, false, false))
            },
            BatchSize::LargeInput,
        )
    });

    // Jittery dense input (as a fast pen delivers it) smoothed by the pulled-string lazy mouse.
    let jittery: Vec<StrokePoint> = (0..2000)
        .map(|i| {
            let t = i as f64 / 1999.0;
            let jx = ((i * 7919) % 13) as f64 - 6.0;
            let jy = ((i * 104_729) % 11) as f64 - 5.0;
            StrokePoint {
                time: i as f64 * 2.0,
                ..StrokePoint::new(
                    100.0 + t * 824.0 + jx,
                    512.0 + (t * 6.0).sin() * 300.0 + jy,
                    0.8,
                )
            }
        })
        .collect();
    let smoothed = Stroke {
        brush: BrushSettings {
            smoothing: Smoothing {
                enabled: true,
                amount: 0.5,
                pulled_string: true,
                catch_up: true,
                catch_up_on_end: true,
                adjust_for_zoom: false,
            },
            ..hard_round()
        },
        points: jittery,
    };
    group.throughput(Throughput::Elements(smoothed.points.len() as u64));
    group.bench_function("stroke_coverage_smoothed_2000_points", |b| {
        b.iter(|| black_box(stroke_coverage(black_box(&smoothed))))
    });

    let smudge_stroke = Stroke {
        brush: BrushSettings {
            size: 30.0,
            hardness: 0.6,
            spacing: 0.15,
            ..Default::default()
        },
        points: s_curve(60),
    };
    let alpha = alpha_index(&PixelFormat::RGBA8);
    group.throughput(Throughput::Elements(smudge_stroke.points.len() as u64));
    group.bench_function("smudge_stroke_30px", |b| {
        b.iter_batched_ref(
            || base.clone(),
            |target| {
                let mut smudge = Smudge::new(0.6, None, smudge_stroke.brush.size).with_alpha(alpha);
                black_box(apply_dab_stroke(
                    target,
                    &smudge_stroke,
                    None,
                    false,
                    0,
                    |work, fp| smudge.dab(work, fp),
                ))
            },
            BatchSize::LargeInput,
        )
    });

    group.finish();
}

criterion_group!(benches, paint);
criterion_main!(benches);
