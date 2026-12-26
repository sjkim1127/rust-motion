//! CPU (`TinySkiaBackend`) versus GPU (`WgpuBackend`) agreement, and the GPU
//! backend's explicit CPU fallback.
//!
//! These tests need a wgpu adapter. Without one they print a notice and pass,
//! so the default test run works on machines and CI images with no GPU. Set
//! `RUST_MOTION_REQUIRE_GPU=1` to turn "no adapter" into a failure; the GPU CI
//! jobs do this so a missing driver cannot hide as a pass.
#![cfg(feature = "gpu")]

use image::RgbaImage;
use rust_motion_rasterizer::backend::{FrameConfig, FrameSink, RasterizerBackend};
use rust_motion_rasterizer::camera3d::Material3D as BlinnMaterial;
use rust_motion_rasterizer::scene3d::{
    Geometry3D, InstanceTransform, InstancingBuffer, Material3D, Node3D, PbrMaterial, Scene3D,
    Scene3DBackground, Scene3DCamera, Scene3DLight, Transform3D,
};
use rust_motion_rasterizer::{
    BlendMode, Color, GradientStop, MaskMode, Quat, RasterError, Scene, SceneFilter, SceneNode,
    TinySkiaBackend, Transform2D, Vec3, WgpuBackend,
};

const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;
const FPS: f64 = 30.0;
const FRAMES: u32 = 4;
/// Mean absolute per-channel difference (0-255) allowed between CPU and GPU.
/// Edge anti-aliasing and gradient rounding differ between rasterizers and
/// between drivers; a wrong shader or a missing node shows up as a far larger
/// error than this.
const MEAN_TOLERANCE: f64 = 2.0;

fn gpu_or_skip(test: &str) -> Option<WgpuBackend> {
    match WgpuBackend::new() {
        Ok(backend) => {
            let info = backend.adapter_info();
            eprintln!(
                "{test}: adapter '{}' ({}, {})",
                info.name, info.backend, info.device_type
            );
            Some(backend)
        }
        Err(error) => {
            assert!(
                !std::env::var("RUST_MOTION_REQUIRE_GPU").is_ok_and(|v| !v.is_empty() && v != "0"),
                "{test}: RUST_MOTION_REQUIRE_GPU is set but no GPU adapter works: {error}"
            );
            eprintln!("{test}: skipped, no GPU adapter ({error})");
            None
        }
    }
}

fn rect(x: f32, y: f32, w: f32, h: f32, fill: Color, radius: f32) -> SceneNode {
    SceneNode::Rect {
        x,
        y,
        w,
        h,
        fill,
        stroke: None,
        stroke_width: 0.0,
        corner_radius: radius,
    }
}

fn background() -> SceneNode {
    rect(
        0.0,
        0.0,
        WIDTH as f32,
        HEIGHT as f32,
        Color::rgb(18, 24, 38),
        0.0,
    )
}

fn layer(filters: Vec<SceneFilter>, frame: u32) -> SceneNode {
    SceneNode::Layer {
        opacity: 0.9,
        blend_mode: BlendMode::Normal,
        clip: None,
        mask: None,
        mask_mode: MaskMode::Alpha,
        filters,
        shadow: None,
        children: vec![rect(
            30.0 + frame as f32 * 6.0,
            30.0,
            120.0,
            80.0,
            Color::rgb(240, 160, 40),
            8.0,
        )],
    }
}

/// Scenes the GPU path renders natively, as `(label, builder)`.
#[allow(clippy::type_complexity)]
fn gpu_scenes() -> Vec<(&'static str, fn(u32) -> Scene)> {
    vec![
        ("rects_and_circles", |frame| Scene {
            nodes: vec![
                background(),
                rect(
                    16.0 + frame as f32 * 10.0,
                    22.0,
                    90.0,
                    60.0,
                    Color::rgb(235, 95, 45),
                    6.0,
                ),
                SceneNode::Circle {
                    cx: 220.0 - frame as f32 * 5.0,
                    cy: 100.0,
                    r: 40.0,
                    fill: Color::rgba(40, 190, 220, 180),
                    stroke: Some(Color::WHITE),
                    stroke_width: 2.0,
                },
            ],
        }),
        ("gradients", |frame| Scene {
            nodes: vec![
                SceneNode::LinearGradient {
                    x: 0.0,
                    y: 0.0,
                    w: WIDTH as f32,
                    h: HEIGHT as f32,
                    angle_deg: 120.0 + frame as f32 * 5.0,
                    stops: vec![
                        GradientStop {
                            position: 0.0,
                            color: Color::rgb(20, 20, 40),
                        },
                        GradientStop {
                            position: 1.0,
                            color: Color::rgb(180, 40, 120),
                        },
                    ],
                },
                SceneNode::RadialGradient {
                    cx: 160.0,
                    cy: 90.0,
                    r: 70.0 + frame as f32 * 4.0,
                    stops: vec![
                        GradientStop {
                            position: 0.0,
                            color: Color::rgba(255, 255, 255, 220),
                        },
                        GradientStop {
                            position: 1.0,
                            color: Color::rgba(255, 255, 255, 0),
                        },
                    ],
                },
            ],
        }),
        ("text", |frame| Scene {
            nodes: vec![
                background(),
                SceneNode::Text {
                    x: 16.0,
                    y: 60.0,
                    content: format!("Frame {frame} parity"),
                    font_size: 28.0,
                    color: Color::WHITE,
                    font_weight: 400,
                    font_sources: Vec::new(),
                },
            ],
        }),
        ("brightness_contrast_layer", |frame| Scene {
            nodes: vec![
                background(),
                layer(
                    vec![
                        SceneFilter::Brightness { amount: 1.2 },
                        SceneFilter::Contrast { factor: 1.1 },
                    ],
                    frame,
                ),
            ],
        }),
        ("hue_rotate_layer", |frame| Scene {
            nodes: vec![
                background(),
                layer(vec![SceneFilter::HueRotate { degrees: 50.0 }], frame),
            ],
        }),
        ("blur_layer", |frame| Scene {
            nodes: vec![
                background(),
                layer(vec![SceneFilter::Blur { sigma: 2.0 }], frame),
            ],
        }),
    ]
}

/// A scene the GPU path cannot isolate into a bounded island, so it must fall
/// back whole-frame to the CPU (CPU-only `PhotoFilter` variant).
fn unsupported_filter_scene(frame: u32) -> Scene {
    Scene {
        nodes: vec![
            background(),
            // Content-aware fill stays on the CPU.
            layer(
                vec![SceneFilter::Inpaint {
                    hole_rect: [0.15, 0.25, 0.05, 0.05],
                    patch_radius: 3,
                }],
                frame,
            ),
        ],
    }
}

fn mean_abs_diff(a: &RgbaImage, b: &RgbaImage) -> f64 {
    assert_eq!(a.dimensions(), b.dimensions());
    let total: u64 = a
        .as_raw()
        .iter()
        .zip(b.as_raw())
        .map(|(x, y)| u64::from(x.abs_diff(*y)))
        .sum();
    total as f64 / a.as_raw().len().max(1) as f64
}

fn config(frame: u32) -> FrameConfig {
    FrameConfig::new(WIDTH, HEIGHT, frame, FPS)
}

#[test]
fn gpu_matches_cpu_for_every_frame_index() {
    let Some(gpu) = gpu_or_skip("gpu_matches_cpu_for_every_frame_index") else {
        return;
    };
    let cpu = TinySkiaBackend::new();
    for (label, build) in gpu_scenes() {
        let fallbacks_before = gpu.render_stats().cpu_fallback_frames;
        // Render in a scrambled order: the same frame index must give the same
        // picture whichever frames came before it.
        for frame in [2, 0, 3, 1] {
            let scene = build(frame);
            let expected = cpu.render_frame(&scene, &config(frame)).unwrap();
            let actual = gpu.render_frame(&scene, &config(frame)).unwrap();
            let diff = mean_abs_diff(&expected, &actual);
            assert!(
                diff <= MEAN_TOLERANCE,
                "'{label}' frame {frame}: mean abs diff {diff:.3} exceeds {MEAN_TOLERANCE}"
            );
        }
        // Text needs a system font; a machine without one renders it on the CPU
        // for both backends. Everything else must stay on the GPU.
        if label != "text" {
            assert_eq!(
                gpu.render_stats().cpu_fallback_frames,
                fallbacks_before,
                "'{label}' must render on the GPU; last fallback reason: {:?}",
                gpu.last_cpu_fallback_reason()
            );
        }
    }
}

/// Ordered font fallback chains are per glyph: the GPU text atlas and the CPU
/// rasterizer must resolve the same face for each grapheme and agree on pixels.
#[test]
fn font_fallback_chain_matches_on_cpu_and_gpu() {
    let fixture = |name: &str| format!("{}/tests/fonts/{name}", env!("CARGO_MANIFEST_DIR"));
    assert_text_parity(
        "font_fallback_chain_matches_on_cpu_and_gpu",
        "Hi 한글→★",
        vec![fixture("latin.ttf"), fixture("hangul-slanted.ttf")],
    );
}

/// The built-in Hangul and symbol font is drawn from the same outlines on both backends.
#[test]
fn generated_font_matches_on_cpu_and_gpu() {
    assert_text_parity(
        "generated_font_matches_on_cpu_and_gpu",
        "뷁 러스트 ✓→",
        Vec::new(),
    );
}

fn assert_text_parity(test: &str, content: &str, font_sources: Vec<String>) {
    let Some(gpu) = gpu_or_skip(test) else {
        return;
    };
    let cpu = TinySkiaBackend::new();
    let scene = Scene {
        nodes: vec![
            background(),
            SceneNode::Text {
                x: 16.0,
                y: 100.0,
                content: content.into(),
                font_size: 28.0,
                color: Color::WHITE,
                font_weight: 400,
                font_sources,
            },
        ],
    };
    let expected = cpu.render_frame(&scene, &config(0)).unwrap();
    let actual = gpu.render_frame(&scene, &config(0)).unwrap();
    let ink = |image: &RgbaImage| {
        image
            .pixels()
            .filter(|pixel| pixel.0[0] > 100 && pixel.0[1] > 100)
            .count()
    };
    assert!(ink(&expected) > 100, "{test}: the CPU should draw ink");
    assert!(ink(&actual) > 100, "{test}: the GPU should draw ink");
    let diff = mean_abs_diff(&expected, &actual);
    assert!(
        diff <= MEAN_TOLERANCE,
        "{test}: mean abs diff {diff:.3} exceeds {MEAN_TOLERANCE}"
    );
}

#[test]
fn unsupported_effect_falls_back_to_cpu_with_telemetry() {
    let Some(gpu) = gpu_or_skip("unsupported_effect_falls_back_to_cpu_with_telemetry") else {
        return;
    };
    let cpu = TinySkiaBackend::new();
    for frame in 0..FRAMES {
        let scene = unsupported_filter_scene(frame);
        let expected = cpu.render_frame(&scene, &config(frame)).unwrap();
        let actual = gpu.render_frame(&scene, &config(frame)).unwrap();
        let diff = mean_abs_diff(&expected, &actual);
        assert!(
            diff <= 0.5,
            "fallback frame {frame} must match the CPU render, mean abs diff {diff:.3}"
        );
    }
    // The fallback must be visible, never silent.
    assert!(
        gpu.render_stats().cpu_fallback_frames + gpu.cpu_island_frames() >= u64::from(FRAMES),
        "fallback frames were not counted: {:?}, cpu islands {}",
        gpu.render_stats(),
        gpu.cpu_island_frames()
    );
    assert!(gpu.last_cpu_fallback_reason().is_some());
}

struct Collect(Vec<(u32, Vec<u8>)>);

impl FrameSink for Collect {
    fn consume(&mut self, frame: u32, rgba: &[u8]) -> Result<(), RasterError> {
        self.0.push((frame, rgba.to_vec()));
        Ok(())
    }
}

/// `render_stream` interleaves GPU frames and CPU fallback frames rendered on
/// worker threads. Frames must still reach the sink in order and match what
/// `render_frame` produces for the same index.
#[test]
fn stream_with_fallback_frames_keeps_order_and_content() {
    let Some(gpu) = gpu_or_skip("stream_with_fallback_frames_keeps_order_and_content") else {
        return;
    };
    let total = 12u32;
    let scene_for = |frame: u32| -> Scene {
        if frame % 3 == 1 {
            unsupported_filter_scene(frame)
        } else {
            gpu_scenes()[(frame as usize) % 2].1(frame)
        }
    };
    let mut sink = Collect(Vec::new());
    gpu.render_stream(total, &|f| Ok(scene_for(f)), &config, &mut sink)
        .unwrap();

    let order: Vec<u32> = sink.0.iter().map(|(frame, _)| *frame).collect();
    assert_eq!(order, (0..total).collect::<Vec<_>>(), "frames out of order");

    let cpu = TinySkiaBackend::new();
    for (frame, rgba) in &sink.0 {
        let streamed = RgbaImage::from_raw(WIDTH, HEIGHT, rgba.clone()).unwrap();
        let expected = cpu
            .render_frame(&scene_for(*frame), &config(*frame))
            .unwrap();
        let diff = mean_abs_diff(&expected, &streamed);
        assert!(
            diff <= MEAN_TOLERANCE,
            "streamed frame {frame}: mean abs diff {diff:.3} exceeds {MEAN_TOLERANCE}"
        );
    }
    let stats = gpu.render_stats();
    assert_eq!(stats.cpu_fallback_frames, 4, "frames 1, 4, 7 and 10");
    assert_eq!(stats.gpu_frames, 8);
}

// ---------------------------------------------------------------------------
// Scene3D: the GPU draws 3D viewports itself and must match the CPU reference.
// ---------------------------------------------------------------------------

fn sphere(radius: f32) -> Geometry3D {
    Geometry3D::Sphere {
        radius,
        rings: 24,
        sectors: 32,
    }
}

fn at(geometry: Geometry3D, material: Material3D, [x, y, z]: [f32; 3]) -> Node3D {
    Node3D::new(geometry, material)
        .with_transform(Transform3D::from_translation(Vec3::new(x, y, z)))
}

/// A node turned by `yaw` and `pitch` radians at `position`.
fn turned(
    geometry: Geometry3D,
    material: Material3D,
    [x, y, z]: [f32; 3],
    [pitch, yaw]: [f32; 2],
) -> Node3D {
    let mut transform = Transform3D::from_euler(pitch, yaw, 0.0);
    transform.translation = Vec3::new(x, y, z);
    Node3D::new(geometry, material).with_transform(transform)
}

fn casting(mut light: Scene3DLight) -> Scene3DLight {
    light.casts_shadows = true;
    light
}

fn camera(position: [f32; 3], fov: f32) -> Scene3DCamera {
    let [x, y, z] = position;
    Scene3DCamera::perspective(Vec3::new(x, y, z), Vec3::new(0.0, 0.0, 0.0), fov)
}

fn lit_scene(frame: u32) -> Scene3D {
    let spin = 0.4 + frame as f32 * 0.2;
    let mut scene = Scene3D::new().with_camera(camera([0.0, 120.0, 420.0], 40.0));
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.25));
    scene.add_light(Scene3DLight::directional(
        Vec3::new(-0.4, -0.8, -0.5),
        Color::rgb(255, 244, 230),
        1.0,
    ));
    scene.add_light(Scene3DLight::point(
        Vec3::new(120.0, 80.0, 150.0),
        Color::rgb(80, 160, 255),
        1.5,
        600.0,
    ));
    scene.add_node(at(
        sphere(60.0),
        Material3D::pbr(Color::rgb(220, 70, 50), 0.0, 0.35),
        [-130.0, 0.0, 0.0],
    ));
    scene.add_node(at(
        sphere(55.0),
        Material3D::pbr(Color::rgb(240, 200, 120), 1.0, 0.15),
        [130.0, 0.0, -20.0],
    ));
    scene.add_node(turned(
        Geometry3D::Cube { size: 90.0 },
        Material3D::pbr(Color::rgb(70, 190, 110), 0.3, 0.6),
        [0.0, 0.0, 0.0],
        [0.5, spin],
    ));
    scene.add_node(at(
        sphere(18.0),
        Material3D::Pbr(
            PbrMaterial::new(Color::rgb(40, 40, 40), 0.0, 0.8)
                .with_emissive(Color::rgb(255, 120, 0), 0.8),
        ),
        [0.0, 90.0, 40.0],
    ));
    scene
}

fn instanced_scene(frame: u32) -> Scene3D {
    let mut scene = Scene3D::new().with_camera(camera([160.0, 180.0, 460.0], 42.0));
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.3));
    scene.add_light(Scene3DLight::directional(
        Vec3::new(-0.3, -0.7, -0.6),
        Color::WHITE,
        1.1,
    ));
    scene.add_node(
        Node3D::new(
            Geometry3D::Cube { size: 26.0 },
            Material3D::pbr(Color::rgb(90, 140, 230), 0.2, 0.45),
        )
        .with_instancing(InstancingBuffer::grid_3d(5, 3, 3, 60.0)),
    );
    let ring = (0..14)
        .map(|i| {
            let angle = i as f32 / 14.0 * std::f32::consts::TAU + frame as f32 * 0.1;
            InstanceTransform::new(
                Vec3::new(
                    angle.cos() * 190.0,
                    (i % 3) as f32 * 30.0,
                    angle.sin() * 190.0,
                ),
                Quat::from_euler(angle, angle * 0.5, 0.0),
                Vec3::new(1.0, 1.0 + (i % 4) as f32 * 0.25, 1.0),
            )
            .with_color(Color::rgb(255, (40 + i * 15) as u8, 90))
        })
        .collect();
    scene.add_node(
        Node3D::new(sphere(14.0), Material3D::pbr(Color::WHITE, 0.0, 0.5))
            .with_instancing(InstancingBuffer::new(ring)),
    );
    scene
}

fn transparent_scene(frame: u32) -> Scene3D {
    let glass = |r, g, b, a| Material3D::Pbr(PbrMaterial::new(Color::rgba(r, g, b, a), 0.0, 0.3));
    let two_sided = |r, g, b, a| {
        Material3D::Pbr(PbrMaterial::new(Color::rgba(r, g, b, a), 0.1, 0.4).double_sided(true))
    };
    let mut scene = Scene3D::new()
        .with_camera(camera([0.0, 90.0, 420.0], 40.0))
        .with_background(Scene3DBackground::Solid {
            color: Color::rgba(40, 10, 60, 90),
        });
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.3));
    scene.add_light(Scene3DLight::directional(
        Vec3::new(0.3, -0.6, -0.7),
        Color::WHITE,
        1.0,
    ));
    scene.add_node(turned(
        Geometry3D::Cube { size: 70.0 },
        Material3D::pbr(Color::rgb(230, 180, 40), 0.0, 0.5),
        [0.0, -10.0, -60.0],
        [0.4, 0.7],
    ));
    scene.add_node(at(
        sphere(65.0),
        glass(60, 220, 120, 110),
        [-80.0, 0.0, 20.0],
    ));
    scene.add_node(at(
        sphere(55.0),
        two_sided(80, 130, 255, 130),
        [85.0, 0.0, 40.0],
    ));
    scene.add_node(turned(
        Geometry3D::Cube { size: 75.0 },
        two_sided(255, 90, 160, 90),
        [0.0, 20.0, 80.0],
        [0.3, 0.6 + frame as f32 * 0.15],
    ));
    scene
}

fn unlit_scene(frame: u32) -> Scene3D {
    let mut scene = Scene3D::new().with_camera(camera([60.0, 150.0, 430.0], 40.0));
    scene.add_node(turned(
        Geometry3D::Cube { size: 80.0 },
        Material3D::unlit(Color::rgb(230, 90, 40)),
        [-120.0, 0.0, 0.0],
        [0.3, 0.5 + frame as f32 * 0.2],
    ));
    scene.add_node(at(
        Geometry3D::Cylinder {
            radius: 40.0,
            height: 100.0,
            segments: 24,
        },
        Material3D::unlit(Color::rgb(40, 200, 220)),
        [0.0, 0.0, 0.0],
    ));
    scene.add_node(turned(
        Geometry3D::Torus {
            r_major: 55.0,
            r_minor: 18.0,
            segs_major: 32,
            segs_minor: 16,
        },
        Material3D::unlit(Color::rgba(250, 240, 80, 170)),
        [125.0, 0.0, 0.0],
        [0.9, 0.2],
    ));
    scene
}

fn blinn_scene(frame: u32) -> Scene3D {
    let blinn = |accepts_lights| {
        Material3D::BlinnPhong(BlinnMaterial {
            ambient: 0.2,
            diffuse: 0.8,
            specular: 0.7,
            shininess: 40.0,
            accepts_lights,
            casts_shadows: true,
        })
    };
    let row = |colors: &[Color], y: f32| {
        InstancingBuffer::new(
            colors
                .iter()
                .enumerate()
                .map(|(i, &color)| {
                    InstanceTransform::new(
                        Vec3::new(i as f32 * 120.0 - 120.0, y, 0.0),
                        Quat::IDENTITY,
                        Vec3::new(1.0, 1.0, 1.0),
                    )
                    .with_color(color)
                })
                .collect(),
        )
    };
    let mut scene = Scene3D::new().with_camera(camera([0.0, 60.0, 440.0], 40.0));
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.4));
    scene.add_light(Scene3DLight::directional(
        Vec3::new(-0.5 + frame as f32 * 0.1, -0.5, -0.7),
        Color::WHITE,
        0.9,
    ));
    scene.add_light(Scene3DLight::spot(
        Vec3::new(0.0, 200.0, 200.0),
        Vec3::new(0.0, -0.7, -0.7),
        Color::rgb(255, 200, 150),
        1.5,
        900.0,
        20.0,
        40.0,
    ));
    let colors = [
        Color::rgb(220, 60, 60),
        Color::rgb(60, 200, 90),
        Color::rgba(70, 110, 240, 180),
    ];
    scene.add_node(Node3D::new(sphere(48.0), blinn(true)).with_instancing(row(&colors, 40.0)));
    scene.add_node(
        Node3D::new(Geometry3D::Cube { size: 40.0 }, blinn(false))
            .with_instancing(row(&colors, -75.0)),
    );
    scene
}

fn wireframe_scene(frame: u32) -> Scene3D {
    let mut scene = Scene3D::new().with_camera(camera([100.0, 140.0, 420.0], 40.0));
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.5));
    scene.add_light(Scene3DLight::default());
    scene.add_node(at(
        sphere(50.0),
        Material3D::wireframe(Color::rgb(250, 250, 250), 1.0),
        [-125.0, 0.0, 0.0],
    ));
    scene.add_node(turned(
        Geometry3D::Cube { size: 90.0 },
        Material3D::wireframe(Color::rgb(80, 255, 120), 3.0),
        [0.0, 0.0, 0.0],
        [0.4, 0.5 + frame as f32 * 0.2],
    ));
    // Solid geometry that hides parts of the lines, and lines over a translucent fill.
    scene.add_node(turned(
        Geometry3D::Cube { size: 55.0 },
        Material3D::pbr(Color::rgb(220, 120, 60), 0.0, 0.5),
        [0.0, 0.0, 0.0],
        [0.4, 0.5 + frame as f32 * 0.2],
    ));
    scene.add_node(at(
        Geometry3D::Cube { size: 90.0 },
        Material3D::wireframe(Color::rgba(0, 220, 255, 140), 5.0),
        [125.0, 0.0, 0.0],
    ));
    scene.add_node(at(
        sphere(30.0),
        Material3D::pbr(Color::rgba(255, 80, 80, 140), 0.0, 0.4),
        [125.0, 0.0, 0.0],
    ));
    scene
}

/// A floor and two objects above it under one shadow-casting light.
fn shadow_scene(lights: &[Scene3DLight], frame: u32) -> Scene3D {
    let matte = |r, g, b| Material3D::Pbr(PbrMaterial::new(Color::rgb(r, g, b), 0.0, 0.8));
    let mut scene = Scene3D::new().with_camera(camera([0.0, 280.0, 340.0], 40.0));
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.2));
    for light in lights {
        scene.add_light(casting(*light));
    }
    scene.add_node(at(
        Geometry3D::Plane {
            width: 460.0,
            height: 320.0,
            subdivisions: 1,
        },
        matte(210, 210, 200),
        [0.0, -60.0, 0.0],
    ));
    scene.add_node(turned(
        Geometry3D::Cube { size: 60.0 },
        matte(220, 80, 60),
        [-60.0, 10.0, 0.0],
        [0.0, 0.5 + frame as f32 * 0.2],
    ));
    scene.add_node(at(sphere(35.0), matte(70, 130, 230), [70.0, 0.0, 20.0]));
    scene
}

fn directional_shadows(frame: u32) -> Scene3D {
    shadow_scene(
        &[Scene3DLight::directional(
            Vec3::new(-0.5, -0.8, -0.3),
            Color::WHITE,
            1.0,
        )],
        frame,
    )
}

fn spot_shadows(frame: u32) -> Scene3D {
    shadow_scene(
        &[Scene3DLight::spot(
            Vec3::new(40.0, 260.0, 120.0),
            Vec3::new(-0.1, -0.9, -0.4),
            Color::WHITE,
            2.0,
            900.0,
            25.0,
            38.0,
        )],
        frame,
    )
}

fn point_shadows(frame: u32) -> Scene3D {
    shadow_scene(
        &[Scene3DLight::point(
            Vec3::new(0.0, 120.0, 30.0),
            Color::WHITE,
            2.0,
            700.0,
        )],
        frame,
    )
}

/// All three casters at once, which uses the smaller shadow map size.
fn mixed_shadows(frame: u32) -> Scene3D {
    shadow_scene(
        &[
            Scene3DLight::directional(Vec3::new(0.6, -0.7, -0.3), Color::rgb(255, 210, 180), 0.6),
            Scene3DLight::spot(
                Vec3::new(-200.0, 200.0, 80.0),
                Vec3::new(0.7, -0.7, -0.2),
                Color::rgb(150, 200, 255),
                1.5,
                900.0,
                20.0,
                35.0,
            ),
            Scene3DLight::point(Vec3::new(20.0, 150.0, 60.0), Color::WHITE, 1.0, 600.0),
        ],
        frame,
    )
}

/// An orthographic camera over mirrored instances, so front faces are clockwise. The back
/// of the double-sided plane faces the camera and takes a flipped normal.
fn mirrored_scene(frame: u32) -> Scene3D {
    let mut scene = Scene3D::new().with_camera(Scene3DCamera::orthographic(
        Vec3::new(0.0, 0.0, 500.0),
        Vec3::new(0.0, 0.0, 0.0),
        100.0,
    ));
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.3));
    scene.add_light(Scene3DLight::directional(
        Vec3::new(-0.3, -0.4, -0.9),
        Color::WHITE,
        1.0,
    ));
    let mirrored = |geometry, material, position: [f32; 3], scale: [f32; 3]| {
        let mut transform = Transform3D::from_euler(0.5, 0.6 + frame as f32 * 0.2, 0.0);
        transform.translation = Vec3::new(position[0], position[1], position[2]);
        transform.scale = Vec3::new(scale[0], scale[1], scale[2]);
        Node3D::new(geometry, material).with_transform(transform)
    };
    scene.add_node(mirrored(
        Geometry3D::Cube { size: 60.0 },
        Material3D::pbr(Color::rgb(230, 90, 60), 0.0, 0.5),
        [-95.0, 0.0, 0.0],
        [-1.0, 1.0, 1.0],
    ));
    scene.add_node(mirrored(
        sphere(38.0),
        Material3D::pbr(Color::rgb(60, 180, 220), 0.4, 0.3),
        [0.0, 0.0, 0.0],
        [1.0, -1.2, 1.0],
    ));
    scene.add_node(
        Node3D::new(
            Geometry3D::Plane {
                width: 80.0,
                height: 80.0,
                subdivisions: 1,
            },
            Material3D::Pbr(
                PbrMaterial::new(Color::rgb(120, 220, 90), 0.0, 0.6).double_sided(true),
            ),
        )
        // Turned past a half turn, so the camera sees its back.
        .with_transform({
            let mut transform = Transform3D::from_euler(-2.2, 0.0, 0.0);
            transform.translation = Vec3::new(100.0, 0.0, 0.0);
            transform
        }),
    );
    scene
}

/// No lights: every surface shows its albedo and emissive colour.
fn lightless_scene(frame: u32) -> Scene3D {
    let mut scene = Scene3D::new().with_camera(camera([0.0, 100.0, 400.0], 40.0));
    for (i, x) in [-110.0, 0.0, 110.0].into_iter().enumerate() {
        scene.add_node(turned(
            Geometry3D::Cube { size: 70.0 },
            Material3D::Pbr(
                PbrMaterial::new(Color::rgb(60 + 80 * i as u8, 100, 200), 0.0, 0.5)
                    .with_emissive(Color::rgb(30, 60, 30), 1.0),
            ),
            [x, 0.0, 0.0],
            [0.5, 0.4 + frame as f32 * 0.2 + i as f32],
        ));
    }
    scene
}

/// Modelled in metres, as scene documents are, with light ranges below one unit.
fn short_range_scene(frame: u32) -> Scene3D {
    let mut scene = Scene3D::new().with_camera(camera([0.0, 1.1, 1.4], 40.0));
    let floor = Geometry3D::Plane {
        width: 2.0,
        height: 2.0,
        subdivisions: 1,
    };
    let white = Material3D::pbr(Color::WHITE, 0.0, 1.0);
    scene.add_node(at(floor, white, [0.0, 0.0, 0.0]));
    let ball = Material3D::pbr(Color::rgb(200, 90, 60), 0.0, 0.6);
    scene.add_node(at(sphere(0.15), ball, [0.0, 0.15, 0.0]));
    let lift = 0.45 + frame as f32 * 0.05;
    scene.add_light(Scene3DLight::point(
        Vec3::new(-0.3, lift, 0.2),
        Color::WHITE,
        2.0,
        0.8,
    ));
    scene.add_light(Scene3DLight::spot(
        Vec3::new(0.4, 0.6, 0.3),
        Vec3::new(-0.5, -1.0, -0.4),
        Color::rgb(120, 170, 255),
        3.0,
        0.9,
        20.0,
        35.0,
    ));
    scene
}

fn viewport(scene: Scene3D, [x, y, w, h]: [f32; 4]) -> SceneNode {
    SceneNode::Scene3D {
        x,
        y,
        w,
        h,
        scene: Box::new(scene),
        opacity: 1.0,
    }
}

/// The canvas background with `nodes` over it.
fn over_background(nodes: Vec<SceneNode>) -> Scene {
    let mut all = vec![background()];
    all.extend(nodes);
    Scene { nodes: all }
}

/// The 3D cases, as `(label, builder)`.
fn scene3d_cases() -> [(&'static str, fn(u32) -> Scene); 15] {
    const PLACE: [f32; 4] = [8.0, 6.0, 304.0, 168.0];
    [
        ("pbr", |f| {
            over_background(vec![viewport(lit_scene(f), PLACE)])
        }),
        ("instancing", |f| {
            over_background(vec![viewport(instanced_scene(f), PLACE)])
        }),
        ("transparency", |f| {
            over_background(vec![
                rect(40.0, 20.0, 120.0, 140.0, Color::rgb(200, 200, 90), 8.0),
                viewport(transparent_scene(f), PLACE),
            ])
        }),
        ("unlit", |f| {
            over_background(vec![viewport(unlit_scene(f), PLACE)])
        }),
        ("blinn", |f| {
            over_background(vec![viewport(blinn_scene(f), PLACE)])
        }),
        ("wireframe", |f| {
            over_background(vec![viewport(wireframe_scene(f), PLACE)])
        }),
        ("directional_shadows", |f| {
            over_background(vec![viewport(directional_shadows(f), PLACE)])
        }),
        ("spot_shadows", |f| {
            over_background(vec![viewport(spot_shadows(f), PLACE)])
        }),
        ("point_shadows", |f| {
            over_background(vec![viewport(point_shadows(f), PLACE)])
        }),
        ("mixed_shadows", |f| {
            over_background(vec![viewport(mixed_shadows(f), PLACE)])
        }),
        ("mirrored", |f| {
            over_background(vec![viewport(mirrored_scene(f), PLACE)])
        }),
        ("lightless", |f| {
            over_background(vec![viewport(lightless_scene(f), PLACE)])
        }),
        ("short_range_lights", |f| {
            over_background(vec![viewport(short_range_scene(f), PLACE)])
        }),
        ("off_canvas", |f| {
            over_background(vec![
                viewport(lit_scene(f), [-90.5, -50.0, 270.0, 190.0]),
                viewport(point_shadows(f), [190.0, 100.0, 220.0, 150.0]),
                rect(
                    150.0,
                    70.0,
                    40.0,
                    40.0,
                    Color::rgba(255, 255, 255, 160),
                    4.0,
                ),
            ])
        }),
        ("translucent_group", |f| {
            over_background(vec![SceneNode::Group {
                transform: Transform2D::translate(30.0, 8.0),
                opacity: 0.55,
                children: vec![
                    rect(0.0, 0.0, 60.0, 60.0, Color::rgb(240, 160, 40), 6.0),
                    viewport(lit_scene(f), [20.0, 10.0, 220.0, 140.0]),
                ],
            }])
        }),
    ]
}

/// How far a GPU frame is from the reference.
#[derive(Debug, Default, Clone, Copy)]
struct Difference {
    /// Largest channel difference.
    max: u8,
    /// Mean absolute channel difference.
    mean: f64,
    /// Share of pixels with a channel that differs by more than [`OUTLIER_STEP`].
    outliers: f64,
}

/// A channel difference above this marks a pixel as an outlier; rounding stays below it.
const OUTLIER_STEP: u8 = 2;

impl Difference {
    fn between(expected: &RgbaImage, actual: &RgbaImage) -> Self {
        assert_eq!(expected.dimensions(), actual.dimensions());
        let pixels = expected.pixels().zip(actual.pixels());
        let outliers = pixels
            .filter(|(a, b)| {
                a.0.iter()
                    .zip(b.0)
                    .any(|(x, y)| x.abs_diff(y) > OUTLIER_STEP)
            })
            .count();
        Self {
            max: expected
                .as_raw()
                .iter()
                .zip(actual.as_raw())
                .map(|(x, y)| x.abs_diff(*y))
                .max()
                .unwrap_or(0),
            mean: mean_abs_diff(expected, actual),
            outliers: outliers as f64 / (expected.width() * expected.height()) as f64,
        }
    }

    fn worst(self, other: Self) -> Self {
        Self {
            max: self.max.max(other.max),
            mean: self.mean.max(other.mean),
            outliers: self.outliers.max(other.outliers),
        }
    }
}

/// Bounds on the mean difference and on the outlier share of every 3D case.
///
/// Measured on Metal (Apple M4 Pro), worst of the two frames: the 3D pass is within one
/// level of the reference except for at most three pixels per frame (up to 49 levels),
/// where an MSAA sample lies within 1/256 pixel of an edge or one of the nine shadow map
/// comparisons of a pixel on a shadow boundary comes out differently. The `transparency`,
/// `off_canvas` and `translucent_group` cases reach a maximum of 13, a mean of 0.048 and
/// 0.79% outliers: that is the anti-aliasing of their 2D rounded rectangles, which
/// differs between the CPU and GPU 2D pipelines without any 3D content. The bounds leave
/// room for the software adapters CI also uses, which were not measured.
const SCENE3D_MEAN: f64 = 0.5;
const SCENE3D_OUTLIERS: f64 = 0.02;

#[test]
fn gpu_draws_3d_viewports_like_the_cpu_reference() {
    let Some(gpu) = gpu_or_skip("gpu_draws_3d_viewports_like_the_cpu_reference") else {
        return;
    };
    let cpu = TinySkiaBackend::new();
    let mut report = Vec::new();
    for (label, build) in scene3d_cases() {
        let mut worst = Difference::default();
        for frame in [0, 2] {
            let scene = build(frame);
            let expected = cpu.render_frame(&scene, &config(frame)).unwrap();
            let actual = gpu.render_frame(&scene, &config(frame)).unwrap();
            worst = worst.worst(Difference::between(&expected, &actual));
        }
        report.push((label, worst));
    }
    for (label, d) in &report {
        eprintln!(
            "{label:>20}: max {:>3}, mean {:.4}, outliers {:.4}%",
            d.max,
            d.mean,
            d.outliers * 100.0
        );
    }
    for (label, d) in &report {
        assert!(
            d.mean <= SCENE3D_MEAN && d.outliers <= SCENE3D_OUTLIERS,
            "'{label}' differs from the CPU reference: {d:?}"
        );
    }
    // The GPU drew every viewport itself.
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
    assert_eq!(
        gpu.cpu_island_frames(),
        0,
        "{:?}",
        gpu.last_cpu_fallback_reason()
    );
}
