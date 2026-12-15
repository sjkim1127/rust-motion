//! Micro-benchmarks for `rust-motion-doc`.
//!
//! Measures document-model operations that run on every panel refresh or
//! edit: walking a 1,110-layer tree, id-to-path lookups, structural edits
//! (insert, shift, remove), unique copy-name generation, and vector path
//! geometry (affine transform, control bounds, segment expansion) plus its
//! JSON round trip.
//!
//! Run with:
//!
//! ```text
//! cargo bench -p rust-motion-doc --bench micro
//! ```

use criterion::{criterion_group, criterion_main, BatchSize, Criterion, Throughput};
use rust_motion_doc::{
    Affine, ColorMode, Document, Knot, Layer, LayerId, Path, SampleType, Size, Subpath,
};
use rust_motion_geom::Point;
use std::hint::black_box;

/// 10 groups x 10 subgroups x 10 raster layers (1,110 layers in total).
fn document() -> Document {
    let mut doc = Document::new(
        "bench",
        Size::new(1920, 1080),
        ColorMode::Rgb,
        SampleType::U8,
    );
    let format = doc.pixel_format();
    for g in 0..10 {
        let subgroups = (0..10)
            .map(|s| {
                let layers = (0..10)
                    .map(|l| Layer::raster(format!("Layer {}", g * 100 + s * 10 + l), format))
                    .collect();
                Layer::group(format!("Group {g}.{s}"), layers)
            })
            .collect();
        doc.layers
            .push(Layer::group(format!("Group {g}"), subgroups));
    }
    doc
}

/// `subpaths` closed smooth subpaths of `knots` knots each, shaped like wobbly circles.
fn path(subpaths: usize, knots: usize) -> Path {
    let subs = (0..subpaths)
        .map(|s| {
            let (cx, cy) = (200.0 + s as f64 * 150.0, 300.0);
            let knots = (0..knots)
                .map(|k| {
                    let t = k as f64 / knots as f64 * std::f64::consts::TAU;
                    let r = 60.0 + 8.0 * (t * 5.0).sin();
                    let (x, y) = (cx + r * t.cos(), cy + r * t.sin());
                    let (dx, dy) = (-t.sin() * 4.0, t.cos() * 4.0);
                    Knot::smooth(
                        Point::new(x, y),
                        Point::new(x - dx, y - dy),
                        Point::new(x + dx, y + dy),
                    )
                })
                .collect();
            Subpath {
                closed: true,
                knots,
                ..Default::default()
            }
        })
        .collect();
    Path::new(subs)
}

fn benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("doc");
    let doc = document();
    let total = doc.layer_count() as u64;

    // Depth-first walk producing (path, depth, layer) for every layer.
    group.throughput(Throughput::Elements(total));
    group.bench_function("walk_1110_layers", |b| b.iter(|| black_box(&doc).walk()));

    // 100 id -> tree-path lookups spread across the tree.
    let walk = doc.walk();
    let ids: Vec<LayerId> = walk.iter().step_by(11).map(|(_, _, l)| l.id).collect();
    group.throughput(Throughput::Elements(ids.len() as u64));
    group.bench_function("path_of_101_ids", |b| {
        b.iter(|| {
            ids.iter()
                .filter_map(|id| doc.path_of(black_box(*id)))
                .map(|p| p.len())
                .sum::<usize>()
        })
    });

    // Insert 10 new layers, shift 10 and remove 10 on a fresh clone of the document.
    let targets: Vec<LayerId> = ids.iter().copied().take(10).collect();
    let format = doc.pixel_format();
    group.throughput(Throughput::Elements(30));
    group.bench_function("edits_insert_shift_remove_30", |b| {
        b.iter_batched(
            || doc.clone(),
            |mut d| {
                let mut inserted = Vec::new();
                for (i, t) in targets.iter().enumerate() {
                    let l = Layer::raster(format!("New {i}"), format);
                    inserted.push(d.insert_above(Some(*t), l));
                }
                for t in &targets {
                    d.shift(*t, 1);
                }
                for id in inserted {
                    d.remove(id);
                }
                d
            },
            BatchSize::LargeInput,
        )
    });

    // Unique "copy" name for a layer in a 1,110-layer document.
    group.throughput(Throughput::Elements(total));
    group.bench_function("copy_name_1110_layers", |b| {
        b.iter(|| doc.copy_name(black_box("Layer 537")))
    });

    // Transform, bound and segment a path with 8 subpaths x 256 smooth knots.
    let p = path(8, 256);
    let m = Affine::rotate(0.3)
        .then(&Affine::scale(1.5))
        .then(&Affine::translate(40.0, -12.0));
    group.throughput(Throughput::Elements(8 * 256));
    group.bench_function("path_transform_bounds_segments_2048_knots", |b| {
        b.iter(|| {
            let t = black_box(&p).transform(&m);
            let bounds = t.control_bounds();
            let segs: usize = t.subpaths.iter().map(|s| s.segments().len()).sum();
            (bounds, segs)
        })
    });

    // JSON round trip of the same path (saved/work paths are persisted as JSON).
    group.bench_function("path_json_roundtrip_2048_knots", |b| {
        b.iter(|| {
            let json = serde_json::to_string(black_box(&p)).unwrap();
            serde_json::from_str::<Path>(&json).unwrap()
        })
    });

    group.finish();
}

criterion_group!(micro, benches);
criterion_main!(micro);
