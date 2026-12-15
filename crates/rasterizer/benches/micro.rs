//! Micro-benchmarks for CPU hot paths that the whole-frame `render_bench` does not isolate.
//!
//! Measured (all CPU, small synthetic inputs built in code):
//! - `generate_fractal_noise_pixmap` for each noise algorithm,
//! - the optical glow, displacement map and directional motion blur pixel filters,
//! - motion-blur subframe accumulation,
//! - shaping and wrapping a paragraph with `TextLayoutEngine` and the bundled font.
//!
//! Run:
//!   cargo bench -p rust-motion-rasterizer --bench micro
//!
//! Smoke check (each benchmark runs once, no timing):
//!   cargo bench -p rust-motion-rasterizer --bench micro -- --test

use std::hint::black_box;
use std::sync::Arc;

use criterion::{criterion_group, criterion_main, BatchSize, BenchmarkId, Criterion, Throughput};
use rust_motion_rasterizer::{
    accumulate_subframes, apply_directional_motion_blur, apply_displacement_map,
    apply_optical_glow, generate_fractal_noise_pixmap, DisplacementMap, FontCache, FractalNoise,
    FractalNoiseType, OpticalGlow, TemporalFilterKernel, TextLayoutEngine, TextStyle,
};
use tiny_skia::Pixmap;

const SIDE: u32 = 128;
const PIXELS: u64 = (SIDE as u64) * (SIDE as u64);

/// A deterministic RGBA test image: a diagonal gradient with a bright square in the middle,
/// so luminance-threshold filters (glow) have something to work on.
fn test_pixmap(side: u32, phase: u32) -> Pixmap {
    let mut pixmap = Pixmap::new(side, side).expect("pixmap");
    let data = pixmap.data_mut();
    for y in 0..side {
        for x in 0..side {
            let i = ((y * side + x) * 4) as usize;
            let bright =
                (side / 3..2 * side / 3).contains(&x) && (side / 3..2 * side / 3).contains(&y);
            let base = ((x + y + phase) * 255 / (2 * side)) as u8;
            let v = if bright { 250 } else { base };
            data[i] = v;
            data[i + 1] = v / 2;
            data[i + 2] = 255 - v;
            data[i + 3] = 255;
        }
    }
    pixmap
}

fn bench_rasterizer(c: &mut Criterion) {
    let mut group = c.benchmark_group("rasterizer");

    // Fractal noise generator: one full pixmap per iteration, per noise algorithm.
    group.throughput(Throughput::Elements(PIXELS));
    for (name, noise_type) in [
        ("simplex", FractalNoiseType::Simplex),
        ("perlin", FractalNoiseType::Perlin),
        ("cellular", FractalNoiseType::Cellular),
    ] {
        let config = FractalNoise {
            noise_type,
            complexity: 4,
            scale_x: 32.0,
            scale_y: 32.0,
            evolution: 0.7,
            ..FractalNoise::default()
        };
        group.bench_with_input(
            BenchmarkId::new("fractal_noise_128", name),
            &config,
            |b, config| {
                b.iter(|| generate_fractal_noise_pixmap(black_box(SIDE), black_box(SIDE), config))
            },
        );
    }

    // In-place pixel filters: clone a prepared source outside the timed section.
    let source = test_pixmap(SIDE, 0);
    let glow = OpticalGlow {
        radius: 8.0,
        anamorphic_ratio: 2.0,
        ..OpticalGlow::default()
    };
    group.bench_function("optical_glow_128", |b| {
        b.iter_batched_ref(
            || source.clone(),
            |pixmap| apply_optical_glow(pixmap, black_box(&glow)).expect("glow"),
            BatchSize::SmallInput,
        )
    });

    let displacement = DisplacementMap {
        max_horizontal: 12.0,
        max_vertical: 12.0,
        ..DisplacementMap::default()
    };
    group.bench_function("displacement_map_128", |b| {
        b.iter_batched_ref(
            || source.clone(),
            |pixmap| apply_displacement_map(pixmap, black_box(&displacement)).expect("displace"),
            BatchSize::SmallInput,
        )
    });

    group.bench_function("directional_motion_blur_128_16", |b| {
        b.iter_batched_ref(
            || source.clone(),
            |pixmap| {
                apply_directional_motion_blur(
                    pixmap,
                    black_box(30.0),
                    black_box(12.0),
                    16,
                    TemporalFilterKernel::Gaussian,
                )
                .expect("motion blur")
            },
            BatchSize::SmallInput,
        )
    });

    // Weighted accumulation of 8 subframes.
    let subframes: Vec<(Pixmap, f32)> = (0..8).map(|i| (test_pixmap(SIDE, i * 8), 0.125)).collect();
    group.throughput(Throughput::Elements(PIXELS * subframes.len() as u64));
    group.bench_function("accumulate_subframes_128x8", |b| {
        b.iter(|| accumulate_subframes(black_box(&subframes)).expect("accumulate"))
    });

    // Text shaping, bidi segmentation, line breaking and glyph positioning.
    let engine = TextLayoutEngine::new(Arc::new(FontCache::bundled()));
    let paragraph = "Rust Motion lays out typography natively: shaping with rustybuzz, \
        bidirectional runs per UAX #9 and line breaks per UAX #14, then positions every glyph. \
        This paragraph wraps across several lines at a fixed width to exercise the full path.";
    let style = TextStyle::new(24.0).with_max_width(320.0);
    group.throughput(Throughput::Bytes(paragraph.len() as u64));
    group.bench_function("text_layout_paragraph", |b| {
        b.iter(|| {
            engine
                .layout(black_box(paragraph), black_box(&style))
                .expect("layout")
        })
    });

    group.finish();
}

criterion_group!(benches, bench_rasterizer);
criterion_main!(benches);
