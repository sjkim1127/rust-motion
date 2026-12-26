//! Micro-benchmarks for CPU hot paths and optional GPU-vs-CPU parity paths
//! that the whole-frame `render_bench` does not isolate.
//!
//! Measured (all deterministic synthetic inputs built in code):
//! - CPU (`rasterizer` group): `generate_fractal_noise_pixmap` for each noise algorithm,
//!   optical glow, displacement map, directional motion blur, lens correction,
//!   film emulation, radial blur (zoom/spin), `Scene3D`, motion-blur subframe accumulation,
//!   `TextLayoutEngine` paragraph layout, a 1080p frame of still images (opaque and with
//!   transparency), and colour adjustments on a 640x360 layer.
//! - GPU vs CPU (`gpu_vfx_vs_cpu` group, `--features gpu` only): strict-GPU (`cpu_fallback_frames == 0`)
//!   vs `TinySkiaBackend` at `256x256` for `Scene3D`, radial blur, directional/camera motion blur,
//!   lens correction, displacement map, optical glow, film emulation, and complex nested
//!   `FractalNoise`.
//! - CPU (`scene3d` group): a lit Scene3D scene through the CPU reference renderer: preparing
//!   and transforming the geometry (small viewport), shading it, and shading it with shadow maps.
//!
//! Run (CPU only):
//!   cargo bench -p rust-motion-rasterizer --bench micro
//!
//! Run (with GPU vs CPU comparison):
//!   cargo bench -p rust-motion-rasterizer --features gpu --bench micro -- gpu_vfx_vs_cpu
//!
//! Smoke check (each benchmark runs once, no timing):
//!   cargo bench -p rust-motion-rasterizer --bench micro -- --test

use std::hint::black_box;
use std::sync::Arc;

use base64::Engine;
use criterion::{criterion_group, criterion_main, BatchSize, BenchmarkId, Criterion, Throughput};
use rust_motion_rasterizer::algo::{FilterParams, RadialMethod, RadialQuality};
use rust_motion_rasterizer::backend::{FrameConfig, RasterizerBackend};
use rust_motion_rasterizer::film_emulation::apply_film_emulation;
use rust_motion_rasterizer::lens_correction::apply_lens_correction;
use rust_motion_rasterizer::scene::{
    BlendMode, Color, ImageFit, MaskMode, Scene, SceneFilter, SceneNode,
};
use rust_motion_rasterizer::scene3d::render_scene3d_software;
use rust_motion_rasterizer::tiny_skia_backend::filters::apply_photo_filter;
use rust_motion_rasterizer::{
    accumulate_subframes, apply_directional_motion_blur, apply_displacement_map,
    apply_optical_glow, generate_fractal_noise_pixmap, DisplacementMap, FontCache, FractalNoise,
    FractalNoiseType, Geometry3D, InstanceTransform, InstancingBuffer, Node3D, OpticalGlow, Quat,
    Scene3D, Scene3DBackground, Scene3DCamera, Scene3DLight, Scene3DMaterial, TemporalFilterKernel,
    TextLayoutEngine, TextStyle, TinySkiaBackend, Transform3D, Vec3,
};
use tiny_skia::{Pixmap, Transform};

const SIDE: u32 = 128;
const PIXELS: u64 = (SIDE as u64) * (SIDE as u64);

/// A deterministic RGBA test image: a diagonal gradient with a bright square in the middle,
/// so luminance-threshold filters (glow, halation) have something to work on.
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

fn build_scene3d(width: f32, height: f32) -> Scene {
    let mut content = Scene3D::new()
        .with_camera(Scene3DCamera::perspective(
            Vec3::new(2.4, 1.8, 3.6),
            Vec3::new(0.0, 0.0, 0.0),
            45.0,
        ))
        .with_background(Scene3DBackground::Solid {
            color: Color::rgb(16, 22, 36),
        });
    content.add_light(Scene3DLight::ambient(Color::WHITE, 0.35));
    content.add_light(Scene3DLight::directional(
        Vec3::new(-0.6, -0.8, -0.5),
        Color::rgb(255, 240, 210),
        1.1,
    ));
    content.add_node(
        Node3D::new(
            Geometry3D::Cube { size: 1.4 },
            Scene3DMaterial::pbr(Color::rgb(78, 162, 232), 0.3, 0.4),
        )
        .with_transform(Transform3D::from_translation_rotation_scale(
            Vec3::new(-0.4, 0.0, 0.0),
            Quat::from_euler(22.0_f32.to_radians(), 38.0_f32.to_radians(), 0.0),
            Vec3::new(1.0, 1.0, 1.0),
        )),
    );
    content.add_node(
        Node3D::new(
            Geometry3D::Sphere {
                radius: 0.65,
                sectors: 16,
                rings: 12,
            },
            Scene3DMaterial::pbr(Color::rgb(235, 118, 72), 0.2, 0.5),
        )
        .with_transform(Transform3D::from_translation(Vec3::new(1.0, 0.15, -0.3))),
    );
    Scene {
        nodes: vec![SceneNode::Scene3D {
            x: 0.0,
            y: 0.0,
            w: width,
            h: height,
            scene: Box::new(content),
            opacity: 1.0,
        }],
    }
}

/// A `data:` URI of an 800x600 gradient, opaque or with a horizontal alpha ramp.
fn image_data_uri(translucent: bool) -> String {
    let image = image::RgbaImage::from_fn(800, 600, |x, y| {
        let alpha = if translucent { x as u8 } else { 255 };
        image::Rgba([x as u8, y as u8, (x + y) as u8, alpha])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("encode png");
    let encoded = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
    format!("data:image/png;base64,{encoded}")
}

/// Twelve 400x300 images on a 1080p canvas.
fn image_scene(src: &str) -> Scene {
    let nodes = (0..12u32)
        .map(|index| SceneNode::Image {
            src: src.to_string(),
            x: 60.0 + (index % 4) as f32 * 460.0,
            y: 60.0 + (index / 4) as f32 * 330.0,
            w: 400.0,
            h: 300.0,
            fit: ImageFit::Cover,
            opacity: 1.0,
        })
        .collect();
    Scene { nodes }
}

fn bench_images(c: &mut Criterion) {
    let mut group = c.benchmark_group("rasterizer");
    let cpu = TinySkiaBackend::default();
    let config = FrameConfig::new(1920, 1080, 0, 30.0);
    group.throughput(Throughput::Elements(1920 * 1080));
    for (name, translucent) in [("opaque", false), ("alpha", true)] {
        let scene = image_scene(&image_data_uri(translucent));
        group.bench_function(BenchmarkId::new("images_1080p", name), |b| {
            b.iter(|| {
                cpu.render_frame(black_box(&scene), &config)
                    .expect("images")
            })
        });
    }
    group.finish();
}

/// Colour adjustments of a full 640x360 layer.
fn bench_adjustments(c: &mut Criterion) {
    let mut group = c.benchmark_group("rasterizer");
    let cpu = TinySkiaBackend::default();
    let config = FrameConfig::new(640, 360, 0, 30.0);
    group.throughput(Throughput::Elements(640 * 360));
    group.sample_size(10);
    let s_curve = vec![[0.0, 0.0], [0.25, 0.15], [0.75, 0.85], [1.0, 1.0]];
    let filters = [
        (
            "curves",
            SceneFilter::Curves {
                master: s_curve,
                red: Vec::new(),
                green: Vec::new(),
                blue: Vec::new(),
            },
        ),
        (
            "levels",
            SceneFilter::Levels {
                in_black: 0.1,
                in_white: 0.9,
                gamma: 1.2,
                out_black: 0.0,
                out_white: 1.0,
            },
        ),
        (
            "vibrance",
            SceneFilter::Vibrance {
                vibrance: 40.0,
                saturation: 10.0,
            },
        ),
    ];
    for (name, filter) in filters {
        let scene = Scene {
            nodes: vec![SceneNode::Layer {
                opacity: 1.0,
                blend_mode: BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: MaskMode::Alpha,
                filters: vec![filter],
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 640.0,
                    h: 360.0,
                    fill: Color::rgb(200, 120, 60),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            }],
        };
        group.bench_function(BenchmarkId::new("adjustment_360p", name), |b| {
            b.iter(|| {
                cpu.render_frame(black_box(&scene), &config)
                    .expect("adjustment")
            })
        });
    }
    group.finish();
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

    group.bench_function("lens_correction_128", |b| {
        b.iter_batched_ref(
            || source.clone(),
            |pixmap| {
                apply_lens_correction(
                    pixmap,
                    black_box([0.18, -0.05, 0.0, 0.02]),
                    black_box([-0.25, -0.1, 0.0]),
                    black_box([0.02, -0.02]),
                    black_box([0.5, 0.5]),
                );
            },
            BatchSize::SmallInput,
        )
    });

    group.bench_function("film_emulation_128", |b| {
        b.iter_batched_ref(
            || source.clone(),
            |pixmap| {
                apply_film_emulation(
                    pixmap,
                    black_box(35.0),
                    black_box(30.0),
                    black_box(50.0),
                    42,
                    black_box(0.8),
                    black_box(0.6),
                    black_box(4.0),
                    [255, 90, 40, 255],
                );
            },
            BatchSize::SmallInput,
        )
    });

    for (name, method, amount) in [
        ("zoom", RadialMethod::Zoom, 24.0),
        ("spin", RadialMethod::Spin, 18.0),
    ] {
        let params = FilterParams::RadialBlur {
            amount,
            method,
            quality: RadialQuality::Good,
            center_x: 0.5,
            center_y: 0.5,
        };
        group.bench_with_input(
            BenchmarkId::new("radial_blur_128", name),
            &params,
            |b, params| {
                b.iter_batched_ref(
                    || source.clone(),
                    |pixmap| apply_photo_filter(pixmap, black_box(params)).expect("radial blur"),
                    BatchSize::SmallInput,
                )
            },
        );
    }

    let cpu = TinySkiaBackend::new();
    let scene3d = build_scene3d(SIDE as f32, SIDE as f32);
    let scene3d_cfg = FrameConfig::new(SIDE, SIDE, 0, 30.0);
    group.bench_function("scene3d_128", |b| {
        b.iter(|| {
            cpu.render_frame(black_box(&scene3d), black_box(&scene3d_cfg))
                .expect("scene3d")
        })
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

#[cfg(feature = "gpu")]
fn bench_gpu_vfx_vs_cpu(c: &mut Criterion) {
    use rust_motion_rasterizer::scene::{
        BlendMode, ClipRegion, MaskMode, SceneFilter, Transform2D,
    };
    use rust_motion_rasterizer::wgpu_backend::WgpuBackend;
    use rust_motion_rasterizer::{
        DisplacementChannel, DisplacementWrap, FractalType, GlowBlendMode,
    };

    const W: u32 = 256;
    const H: u32 = 256;

    let Ok(gpu) = WgpuBackend::new().map(|b| b.with_strict_gpu(true)) else {
        eprintln!("GPU adapter unavailable; skipping gpu_vfx_vs_cpu micro-benchmarks");
        return;
    };
    let cpu = TinySkiaBackend::new();
    let cfg = FrameConfig::new(W, H, 0, 30.0);

    let bg = SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
        fill: Color::rgb(18, 26, 44),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    let subject = vec![
        SceneNode::Rect {
            x: 32.0,
            y: 32.0,
            w: 192.0,
            h: 192.0,
            fill: Color::rgb(235, 110, 60),
            stroke: Some(Color::rgb(255, 240, 200)),
            stroke_width: 4.0,
            corner_radius: 16.0,
        },
        SceneNode::Circle {
            cx: 128.0,
            cy: 128.0,
            r: 48.0,
            fill: Color::rgb(250, 250, 245),
            stroke: None,
            stroke_width: 0.0,
        },
    ];

    let mut disp_map = vec![0u8; 32 * 32 * 4];
    for y in 0..32u32 {
        for x in 0..32u32 {
            let idx = ((y * 32 + x) * 4) as usize;
            disp_map[idx] = (x * 8) as u8;
            disp_map[idx + 1] = (y * 8) as u8;
            disp_map[idx + 2] = 128;
            disp_map[idx + 3] = 255;
        }
    }

    let wrap_filter = |filter: SceneFilter| Scene {
        nodes: vec![
            bg.clone(),
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: MaskMode::Alpha,
                filters: vec![filter],
                shadow: None,
                children: subject.clone(),
            },
        ],
    };

    let complex_nested_noise = Scene {
        nodes: vec![
            bg.clone(),
            SceneNode::Layer {
                opacity: 0.9,
                blend_mode: BlendMode::Normal,
                clip: Some(ClipRegion::Rect {
                    x: 16.0,
                    y: 16.0,
                    w: 224.0,
                    h: 224.0,
                    corner_radius: 20.0,
                }),
                mask: None,
                mask_mode: MaskMode::Alpha,
                filters: vec![SceneFilter::Blur { sigma: 1.5 }],
                shadow: None,
                children: vec![
                    SceneNode::Rect {
                        x: 24.0,
                        y: 24.0,
                        w: 208.0,
                        h: 208.0,
                        fill: Color::rgb(60, 100, 160),
                        stroke: None,
                        stroke_width: 0.0,
                        corner_radius: 0.0,
                    },
                    SceneNode::Group {
                        transform: Transform2D {
                            tx: 100.0,
                            ty: 56.0,
                            scale_x: 0.9,
                            scale_y: 0.8,
                            rotate_deg: 22.0,
                        },
                        opacity: 0.8,
                        children: vec![SceneNode::FractalNoise {
                            x: -40.0,
                            y: -24.0,
                            w: 144.0,
                            h: 112.0,
                            noise_type: FractalNoiseType::Perlin,
                            fractal_type: FractalType::Turbulent,
                            contrast: 1.2,
                            brightness: 0.0,
                            complexity: 3,
                            scale_x: 16.0,
                            scale_y: 16.0,
                            evolution: 0.4,
                            seed: 19,
                            opacity: 1.0,
                        }],
                    },
                    SceneNode::Circle {
                        cx: 184.0,
                        cy: 172.0,
                        r: 32.0,
                        fill: Color::rgb(240, 200, 70),
                        stroke: None,
                        stroke_width: 0.0,
                    },
                ],
            },
        ],
    };

    let scenes: Vec<(&str, Scene)> = vec![
        ("scene3d", build_scene3d(W as f32, H as f32)),
        (
            "radial_blur_zoom",
            wrap_filter(SceneFilter::RadialBlur {
                amount: 24.0,
                spin: false,
                center_x: 0.5,
                center_y: 0.5,
            }),
        ),
        (
            "radial_blur_spin",
            wrap_filter(SceneFilter::RadialBlur {
                amount: 18.0,
                spin: true,
                center_x: 0.45,
                center_y: 0.55,
            }),
        ),
        (
            "directional_motion_blur_box",
            wrap_filter(SceneFilter::DirectionalMotionBlur {
                angle_deg: 25.0,
                length: 16.0,
                samples: 16,
                kernel: TemporalFilterKernel::Box,
            }),
        ),
        (
            "directional_motion_blur_gaussian",
            wrap_filter(SceneFilter::DirectionalMotionBlur {
                angle_deg: -15.0,
                length: 12.0,
                samples: 12,
                kernel: TemporalFilterKernel::Gaussian,
            }),
        ),
        (
            "camera_motion_blur",
            wrap_filter(SceneFilter::CameraMotionBlur {
                shutter_angle: 180.0,
                samples: 10,
                shutter_phase: -90.0,
                angle_deg: Some(10.0),
                kernel: TemporalFilterKernel::Triangle,
            }),
        ),
        (
            "lens_correction",
            wrap_filter(SceneFilter::LensCorrection {
                distortion: [0.18, -0.05, 0.0, 0.02],
                vignette: [-0.25, -0.1, 0.0],
                tca: [0.02, -0.02],
                center: [0.5, 0.5],
            }),
        ),
        (
            "displacement_map_procedural",
            wrap_filter(SceneFilter::DisplacementMap {
                channel_x: DisplacementChannel::Red,
                channel_y: DisplacementChannel::Green,
                max_horizontal: 10.0,
                max_vertical: 8.0,
                wrap_mode: DisplacementWrap::Clamp,
                map_source: None,
                map_width: 0,
                map_height: 0,
            }),
        ),
        (
            "displacement_map_texture_wrap",
            wrap_filter(SceneFilter::DisplacementMap {
                channel_x: DisplacementChannel::Red,
                channel_y: DisplacementChannel::Green,
                max_horizontal: 8.0,
                max_vertical: 8.0,
                wrap_mode: DisplacementWrap::Wrap,
                map_source: Some(disp_map),
                map_width: 32,
                map_height: 32,
            }),
        ),
        (
            "optical_glow_add",
            wrap_filter(SceneFilter::OpticalGlow {
                threshold: 0.4,
                radius: 6.0,
                intensity: 0.9,
                anamorphic_ratio: 1.5,
                tint: Some([255, 200, 140, 255]),
                blend_mode: GlowBlendMode::Add,
            }),
        ),
        (
            "optical_glow_screen",
            wrap_filter(SceneFilter::OpticalGlow {
                threshold: 0.4,
                radius: 6.0,
                intensity: 0.8,
                anamorphic_ratio: 1.0,
                tint: None,
                blend_mode: GlowBlendMode::Screen,
            }),
        ),
        (
            "film_emulation",
            wrap_filter(SceneFilter::FilmEmulation {
                grain_amount: 35.0,
                grain_size: 30.0,
                grain_roughness: 50.0,
                grain_seed: 42,
                halation_intensity: 0.8,
                halation_threshold: 0.6,
                halation_radius: 6.0,
                halation_color: [255, 90, 40, 255],
            }),
        ),
        ("complex_nested_fractal_noise", complex_nested_noise),
    ];

    let mut group = c.benchmark_group("gpu_vfx_vs_cpu");
    group.throughput(Throughput::Elements((W as u64) * (H as u64)));
    for (name, scene) in &scenes {
        // Warm up GPU once so lazy OnceLock shader/pipeline creation is excluded.
        gpu.render_frame(scene, &cfg)
            .unwrap_or_else(|e| panic!("strict GPU warmup failed for {name}: {e}"));
        assert_eq!(
            gpu.render_stats().cpu_fallback_frames,
            0,
            "{name} fell back to CPU"
        );
        group.bench_with_input(BenchmarkId::new("cpu", name), scene, |b, s| {
            b.iter(|| {
                cpu.render_frame(black_box(s), black_box(&cfg))
                    .expect("cpu")
            })
        });
        group.bench_with_input(BenchmarkId::new("gpu", name), scene, |b, s| {
            b.iter(|| {
                gpu.render_frame(black_box(s), black_box(&cfg))
                    .expect("gpu")
            })
        });
    }
    group.finish();
}

#[cfg(not(feature = "gpu"))]
fn bench_gpu_vfx_vs_cpu(_c: &mut Criterion) {}

criterion_group!(
    benches,
    bench_rasterizer,
    bench_images,
    bench_adjustments,
    bench_scene3d,
    bench_gpu_vfx_vs_cpu
);
criterion_main!(benches);
