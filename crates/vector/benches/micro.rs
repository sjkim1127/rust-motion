//! Micro-benchmarks for `rust-motion-vector`.
//!
//! Measures the vector pipeline on synthetic paths: Bezier flattening of a 2048-knot smooth
//! closed curve, fill coverage of that curve over 512x512, boolean path operations (combine,
//! subtract, intersect, exclude) rasterised over 512x512, dashed round-join stroke geometry,
//! a full fill + stroke shape render to an RGBA8 surface, and contour auto-tracing of a 256x256
//! mask back into curves.
//!
//! Run with: `cargo bench -p rust-motion-vector --bench micro`

use std::f64::consts::TAU;
use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_color::{Color, PixelFormat};
use rust_motion_doc::{
    Fill, Knot, LineCap, LineJoin, Path, PathOp, ShapeLayer, ShapeStroke, Subpath,
};
use rust_motion_geom::{Point, Rect, Size};
use rust_motion_vector::{
    fill_rasterizer, flatten_path, path_coverage, render_shape, shapes, stroke_polygons,
    trace::trace_mask, StrokeStyle, DEFAULT_TOLERANCE,
};

const KNOTS: usize = 2048;

/// A smooth closed "flower" curve of `n` knots with tangent handles, centred in a `size` box.
fn flower(n: usize, size: f64) -> Path {
    let c = size / 2.0;
    let r = |a: f64| size * (0.32 + 0.1 * (a * 7.0).sin() + 0.04 * (a * 23.0).cos());
    let pt = |a: f64| (c + r(a) * a.cos(), c + r(a) * a.sin());
    let h = TAU / n as f64 / 3.0;
    let knots = (0..n)
        .map(|i| {
            let a = TAU * i as f64 / n as f64;
            let (p, pi, po) = (pt(a), pt(a - h), pt(a + h));
            Knot::smooth(
                Point::new(p.0, p.1),
                Point::new(pi.0, pi.1),
                Point::new(po.0, po.1),
            )
        })
        .collect();
    Path::new(vec![Subpath {
        closed: true,
        knots,
        op: PathOp::Combine,
    }])
}

/// Overlapping ellipses, polygons and a star folded together with every path operation.
fn boolean_path() -> Path {
    let pieces = [
        (shapes::ellipse(40.0, 40.0, 300.0, 300.0), PathOp::Combine),
        (shapes::ellipse(200.0, 160.0, 280.0, 280.0), PathOp::Combine),
        (
            shapes::polygon(120.0, 120.0, 260.0, 260.0, 12, 0.5),
            PathOp::Subtract,
        ),
        (
            shapes::rounded_rect(60.0, 60.0, 400.0, 380.0, [40.0; 4]),
            PathOp::Intersect,
        ),
        (
            shapes::polygon(240.0, 20.0, 240.0, 240.0, 7, 1.0),
            PathOp::Exclude,
        ),
    ];
    let subpaths = pieces
        .into_iter()
        .flat_map(|(p, op)| p.subpaths.into_iter().map(move |s| s.with_op(op)))
        .collect();
    Path::new(subpaths)
}

/// A 256x256 mask of several overlapping soft blobs, one with a hole.
fn blob_mask(n: usize) -> Vec<f32> {
    let blobs = [
        (70.0, 80.0, 50.0),
        (160.0, 110.0, 60.0),
        (110.0, 190.0, 45.0),
        (200.0, 200.0, 30.0),
    ];
    (0..n * n)
        .map(|i| {
            let (x, y) = ((i % n) as f64, (i / n) as f64);
            let mut v: f64 = 0.0;
            for (bx, by, br) in blobs {
                let d = ((x - bx).powi(2) + (y - by).powi(2)).sqrt();
                v = v.max((br - d).clamp(0.0, 1.0));
            }
            let hole = ((x - 160.0).powi(2) + (y - 110.0).powi(2)).sqrt();
            if hole < 20.0 {
                v = 0.0;
            }
            v as f32
        })
        .collect()
}

fn vector(c: &mut Criterion) {
    let mut group = c.benchmark_group("vector");
    let canvas = Rect::from_size(Size::new(512, 512));
    let curve = flower(KNOTS, 512.0);

    group.throughput(Throughput::Elements(KNOTS as u64));
    group.bench_function("flatten_2048_knots", |b| {
        b.iter(|| black_box(flatten_path(black_box(&curve), DEFAULT_TOLERANCE)))
    });

    group.throughput(Throughput::Elements(canvas.size().area()));
    group.bench_function("fill_coverage_512", |b| {
        b.iter(|| black_box(path_coverage(black_box(&curve), canvas)))
    });

    let ops = boolean_path();
    group.bench_function("boolean_ops_coverage_512", |b| {
        b.iter(|| black_box(fill_rasterizer(black_box(&ops), DEFAULT_TOLERANCE).render(canvas)))
    });

    let lines = flatten_path(&curve, 0.05);
    let style = StrokeStyle {
        width: 6.0,
        cap: LineCap::Round,
        join: LineJoin::Round,
        dashes: vec![18.0, 9.0],
        ..Default::default()
    };
    group.throughput(Throughput::Elements(KNOTS as u64));
    group.bench_function("stroke_polygons_dashed_round", |b| {
        b.iter(|| {
            black_box(stroke_polygons(
                black_box(&lines),
                &style,
                DEFAULT_TOLERANCE,
            ))
        })
    });

    let shape = ShapeLayer {
        path: curve.clone(),
        fill: Some(Fill::Solid(Color::rgb(0.9, 0.3, 0.2))),
        stroke: Some(ShapeStroke {
            width: 8.0,
            join: LineJoin::Round,
            ..Default::default()
        }),
        ..Default::default()
    };
    group.throughput(Throughput::Elements(canvas.size().area()));
    group.bench_function("render_shape_fill_stroke_512_rgba8", |b| {
        b.iter(|| black_box(render_shape(black_box(&shape), PixelFormat::RGBA8, canvas)))
    });

    let n = 256;
    let mask = blob_mask(n);
    let mask_rect = Rect::from_size(Size::new(n as u32, n as u32));
    group.throughput(Throughput::Elements((n * n) as u64));
    group.bench_function("trace_mask_256", |b| {
        b.iter(|| black_box(trace_mask(black_box(&mask), mask_rect, 0.0, 1.0)))
    });

    group.finish();
}

criterion_group!(benches, vector);
criterion_main!(benches);
