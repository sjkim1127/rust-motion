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
use rust_motion_rasterizer::{
    BlendMode, Color, GradientStop, MaskMode, RasterError, Scene, SceneFilter, SceneNode,
    TinySkiaBackend, WgpuBackend,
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
