//! Micro-benchmarks for CPU hot paths that the whole-frame `render_bench` does not isolate.
//!
//! Measured (all CPU, small synthetic inputs built in code):
//! - `generate_fractal_noise_pixmap` for each noise algorithm,
//! - the optical glow, displacement map and directional motion blur pixel filters,
//! - motion-blur subframe accumulation,
//! - shaping and wrapping a paragraph with `TextLayoutEngine` and the bundled font,
//! - a lit Scene3D scene through the CPU reference renderer: preparing and transforming the
//!   geometry (small viewport), shading it, and shading it with shadow maps.
//!
//! Run:
//!   cargo bench -p rust-motion-rasterizer --bench micro
//!
//! Smoke check (each benchmark runs once, no timing):
//!   cargo bench -p rust-motion-rasterizer --bench micro -- --test

use std::hint::black_box;
use std::sync::Arc;

use criterion::{criterion_group, criterion_main, BatchSize, BenchmarkId, Criterion, Throughput};
use rust_motion_rasterizer::scene3d::render_scene3d_software;
use rust_motion_rasterizer::{
    accumulate_subframes, apply_directional_motion_blur, apply_displacement_map,
    apply_optical_glow, generate_fractal_noise_pixmap, Color, DisplacementMap, FontCache,
    FractalNoise, FractalNoiseType, Geometry3D, InstanceTransform, InstancingBuffer, Node3D,
    OpticalGlow, Quat, Scene3D, Scene3DCamera, Scene3DLight, Scene3DMaterial, TemporalFilterKernel,
    TextLayoutEngine, TextStyle, Transform3D, Vec3,
};
use tiny_skia::{Pixmap, Transform};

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

/// A floor, 36 instanced spheres, a torus, a translucent ball and a wireframe box, under an
/// ambient, a directional, a point and a spot light.
fn lit_scene(shadows: bool) -> Scene3D {
    let camera = Scene3DCamera::perspective(
        Vec3::new(140.0, 190.0, 330.0),
        Vec3::new(0.0, 0.0, 0.0),
        40.0,
    );
    let mut scene = Scene3D::new().with_camera(camera);
    let at = |x: f32, y: f32, z: f32| Transform3D::from_translation(Vec3::new(x, y, z));

    let floor = Geometry3D::Plane {
        width: 420.0,
        height: 420.0,
        subdivisions: 4,
    };
    let paint = Scene3DMaterial::pbr(Color::rgb(210, 210, 200), 0.0, 0.8);
    scene.add_node(Node3D::new(floor, paint).with_transform(at(0.0, -22.0, 0.0)));

    let spheres = (0..36u8)
        .map(|i| {
            let (row, column) = (i / 6, i % 6);
            InstanceTransform::new(
                Vec3::new(
                    f32::from(column) * 44.0 - 110.0,
                    0.0,
                    f32::from(row) * 44.0 - 110.0,
                ),
                Quat::IDENTITY,
                Vec3::new(1.0, 1.0, 1.0),
            )
            .with_color(Color::rgb(60 + 30 * column, 90, 220 - 25 * row))
        })
        .collect();
    let ball = Geometry3D::Sphere {
        radius: 14.0,
        rings: 16,
        sectors: 24,
    };
    let metal = Scene3DMaterial::pbr(Color::WHITE, 0.3, 0.35);
    scene.add_node(Node3D::new(ball, metal).with_instancing(InstancingBuffer::new(spheres)));

    let torus = Geometry3D::Torus {
        r_major: 90.0,
        r_minor: 10.0,
        segs_major: 64,
        segs_minor: 24,
    };
    let gold = Scene3DMaterial::pbr(Color::rgb(230, 180, 60), 1.0, 0.25);
    scene.add_node(Node3D::new(torus, gold).with_transform(at(0.0, 50.0, 0.0)));

    let glass = Geometry3D::Sphere {
        radius: 45.0,
        rings: 24,
        sectors: 32,
    };
    let tint = Scene3DMaterial::pbr(Color::rgba(90, 170, 255, 110), 0.1, 0.15);
    scene.add_node(Node3D::new(glass, tint).with_transform(at(40.0, 40.0, 80.0)));

    let lines = Scene3DMaterial::wireframe(Color::rgb(40, 230, 120), 1.5);
    let cage = Geometry3D::Cube { size: 110.0 };
    scene.add_node(Node3D::new(cage, lines).with_transform(at(-90.0, 35.0, 90.0)));

    let mut sun =
        Scene3DLight::directional(Vec3::new(-0.4, -1.0, -0.3), Color::rgb(255, 240, 220), 0.7);
    let mut lamp = Scene3DLight::point(
        Vec3::new(80.0, 90.0, 80.0),
        Color::rgb(130, 170, 255),
        1.2,
        500.0,
    );
    let mut spot = Scene3DLight::spot(
        Vec3::new(-120.0, 160.0, 60.0),
        Vec3::new(0.6, -1.0, -0.3),
        Color::WHITE,
        0.8,
        600.0,
        20.0,
        35.0,
    );
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.2));
    for light in [&mut sun, &mut lamp, &mut spot] {
        light.casts_shadows = shadows;
        scene.add_light(*light);
    }
    scene
}

fn bench_scene3d(c: &mut Criterion) {
    let mut group = c.benchmark_group("scene3d");
    group.sample_size(20);
    for (name, width, height, shadows) in [
        ("geometry_64x36", 64, 36, false),
        ("lit_640x360", 640, 360, false),
        ("lit_shadows_640x360", 640, 360, true),
    ] {
        let scene = lit_scene(shadows);
        let mut pixmap = Pixmap::new(width, height).expect("pixmap");
        group.throughput(Throughput::Elements(u64::from(width) * u64::from(height)));
        group.bench_function(name, |b| {
            b.iter(|| {
                render_scene3d_software(
                    black_box(&scene),
                    0.0,
                    0.0,
                    width as f32,
                    height as f32,
                    1.0,
                    &mut pixmap,
                    Transform::identity(),
                )
            })
        });
    }
    group.finish();
}

criterion_group!(benches, bench_rasterizer, bench_scene3d);
criterion_main!(benches);
