use super::*;
use crate::backend::{FrameConfig, RasterizerBackend};
use crate::scene::{Color, GradientStop, ImageFit, Scene, SceneNode};

/// NVIDIA's Vulkan driver crashed the process when threads created instances at
/// the same time, or exited after the last one had been dropped.
#[test]
fn gpu_instances_can_be_created_and_dropped_on_many_threads() {
    for _ in 0..12 {
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    start.wait();
                    drop(super::adapter::create_instance());
                });
            }
        });
    }
}

#[test]
fn test_wgpu_backend_init() {
    match WgpuBackend::new() {
        Ok(backend) => {
            println!("GPU backend initialised successfully");
            // Render a minimal 64x64 scene
            let scene = crate::scene::Scene::new();
            let config = FrameConfig::new(64, 64, 0, 30.0);
            let img = backend
                .render_frame(&scene, &config)
                .expect("GPU render failed");
            assert_eq!(img.width(), 64);
            assert_eq!(img.height(), 64);
        }
        Err(e) => {
            // In CI / headless without GPU this is expected, unless the job
            // declares that it has an adapter.
            assert!(
                !std::env::var("RUST_MOTION_REQUIRE_GPU").is_ok_and(|v| !v.is_empty() && v != "0"),
                "RUST_MOTION_REQUIRE_GPU is set but no GPU adapter works: {e}"
            );
            println!("GPU backend unavailable (expected in headless CI): {e}");
        }
    }
}

#[test]
fn offscreen_layer_pool_reuses_resolution_slots() {
    let Ok(backend) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping offscreen pool test");
        return;
    };
    let first = backend.offscreen_layer_slot(64, 32);
    let second = backend.offscreen_layer_slot(64, 32);
    let different = backend.offscreen_layer_slot(32, 32);
    assert!(Arc::ptr_eq(&first, &second));
    assert!(!Arc::ptr_eq(&first, &different));
    let slot = first.lock().expect("offscreen layer slot lock poisoned");
    let _binding = backend.offscreen_layer_binding(&slot);
    let destination = GpuFrameSlot::new(&backend.ctx.device, 64, 32, false);
    let submission = backend
        .composite_external_texture(&slot, &destination, 64, 32, 0.5)
        .expect("offscreen composite submission failed");
    backend
        .ctx
        .device
        .poll(wgpu::Maintain::wait_for(submission));
}

#[test]
fn gpu_plain_rects_match_cpu_pixels_exactly() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping exact plain-rect parity test");
        return;
    };
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 128.0,
                h: 96.0,
                fill: Color::rgb(15, 23, 42),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Rect {
                x: 16.0,
                y: 12.0,
                w: 48.0,
                h: 32.0,
                fill: Color::rgb(80, 160, 220),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
        ],
    };
    let config = FrameConfig::new(128, 96, 0, 30.0);
    let cpu = TinySkiaBackend::headless()
        .render_frame(&scene, &config)
        .expect("CPU render failed");
    let gpu = gpu
        .render_frame(&scene, &config)
        .expect("GPU render failed");
    assert_eq!(gpu.as_raw(), cpu.as_raw());
}

#[test]
fn gpu_disjoint_texture_layer_matches_cpu_pixels() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping disjoint texture parity test");
        return;
    };
    let red_path = std::env::temp_dir().join(format!(
        "rust-motion-disjoint-red-{}.png",
        std::process::id()
    ));
    let blue_path = std::env::temp_dir().join(format!(
        "rust-motion-disjoint-blue-{}.png",
        std::process::id()
    ));
    image::RgbaImage::from_pixel(2, 2, image::Rgba([240, 32, 24, 255]))
        .save(&red_path)
        .unwrap();
    image::RgbaImage::from_pixel(2, 2, image::Rgba([24, 64, 240, 255]))
        .save(&blue_path)
        .unwrap();
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 64.0,
                h: 32.0,
                fill: Color::rgb(12, 18, 28),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 0.5,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: Vec::new(),
                shadow: None,
                children: vec![
                    SceneNode::Group {
                        transform: crate::scene::Transform2D::translate(4.0, 4.0),
                        opacity: 1.0,
                        children: vec![SceneNode::Image {
                            src: red_path.to_string_lossy().into_owned(),
                            x: 0.0,
                            y: 0.0,
                            w: 20.0,
                            h: 20.0,
                            fit: ImageFit::Fill,
                            opacity: 1.0,
                        }],
                    },
                    SceneNode::Group {
                        transform: crate::scene::Transform2D::translate(36.0, 4.0),
                        opacity: 1.0,
                        children: vec![SceneNode::Image {
                            src: blue_path.to_string_lossy().into_owned(),
                            x: 0.0,
                            y: 0.0,
                            w: 20.0,
                            h: 20.0,
                            fit: ImageFit::Fill,
                            opacity: 1.0,
                        }],
                    },
                ],
            },
        ],
    };
    let config = FrameConfig::new(64, 32, 0, 30.0);
    assert!(gpu_supports_scene(&scene));
    let cpu = TinySkiaBackend::headless()
        .render_frame(&scene, &config)
        .expect("CPU render failed");
    let gpu_image = gpu
        .render_frame(&scene, &config)
        .expect("GPU render failed");
    assert_eq!(gpu_image.as_raw(), cpu.as_raw());
    let _ = std::fs::remove_file(red_path);
    let _ = std::fs::remove_file(blue_path);
}

#[test]
fn gpu_overlapping_texture_layer_composites_on_gpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping overlapping texture parity test");
        return;
    };
    let red_path = std::env::temp_dir().join(format!(
        "rust-motion-overlap-red-{}.png",
        std::process::id()
    ));
    let blue_path = std::env::temp_dir().join(format!(
        "rust-motion-overlap-blue-{}.png",
        std::process::id()
    ));
    image::RgbaImage::from_pixel(2, 2, image::Rgba([240, 32, 24, 255]))
        .save(&red_path)
        .unwrap();
    image::RgbaImage::from_pixel(2, 2, image::Rgba([24, 64, 240, 255]))
        .save(&blue_path)
        .unwrap();
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 64.0,
                h: 32.0,
                fill: Color::rgb(12, 18, 28),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 0.5,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![crate::scene::SceneFilter::Opacity { amount: 0.8 }],
                shadow: None,
                children: vec![
                    SceneNode::Group {
                        transform: crate::scene::Transform2D::translate(4.0, 4.0),
                        opacity: 1.0,
                        children: vec![SceneNode::Image {
                            src: red_path.to_string_lossy().into_owned(),
                            x: 0.0,
                            y: 0.0,
                            w: 20.0,
                            h: 20.0,
                            fit: ImageFit::Fill,
                            opacity: 1.0,
                        }],
                    },
                    SceneNode::Group {
                        transform: crate::scene::Transform2D::translate(12.0, 4.0),
                        opacity: 1.0,
                        children: vec![SceneNode::Image {
                            src: blue_path.to_string_lossy().into_owned(),
                            x: 0.0,
                            y: 0.0,
                            w: 20.0,
                            h: 20.0,
                            fit: ImageFit::Fill,
                            opacity: 1.0,
                        }],
                    },
                ],
            },
        ],
    };
    let config = FrameConfig::new(64, 32, 0, 30.0);
    let cpu = TinySkiaBackend::headless()
        .render_frame(&scene, &config)
        .expect("CPU render failed");
    let gpu_image = gpu
        .render_frame(&scene, &config)
        .expect("GPU render failed");
    // Apple GPUs match the CPU exactly; lavapipe rounds the 8-bit blend one level differently.
    let max_diff = gpu_image
        .as_raw()
        .iter()
        .zip(cpu.as_raw())
        .map(|(a, b)| a.abs_diff(*b))
        .max();
    assert!(max_diff <= Some(1), "max channel difference: {max_diff:?}");
    let stats = gpu.render_stats();
    assert_eq!(stats.gpu_frames, 1);
    assert_eq!(stats.cpu_fallback_frames, 0);
    let _ = std::fs::remove_file(red_path);
    let _ = std::fs::remove_file(blue_path);
}

#[test]
fn a_frame_drawn_by_the_cpu_fallback_hands_on_its_warnings() {
    let Ok(backend) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping fallback warning test");
        return;
    };
    let backend = backend.with_execution_policy(ExecutionPolicy::ForceCpu);
    let scene = Scene {
        nodes: vec![SceneNode::Shader {
            x: 0.0,
            y: 0.0,
            w: 16.0,
            h: 16.0,
            source: "return vec4<f32>(uv, 0.5, 1.0);".into(),
            time: 0.0,
            params: [0.0; 4],
            opacity: 1.0,
        }],
    };
    backend
        .render_frame(&scene, &FrameConfig::new(16, 16, 0, 30.0))
        .unwrap();

    assert_eq!(
        backend.take_warnings(),
        vec![crate::SHADER_PLACEHOLDER_WARNING.to_string()]
    );
}

/// The GPU-native paths never draw a hidden shader, and still reject its broken source, as
/// `render_frame` does.
#[test]
fn gpu_native_paths_reject_a_shader_that_does_not_compile() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping native shader check test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Shader {
            x: 0.0,
            y: 0.0,
            w: 16.0,
            h: 16.0,
            source: "return nothing;".into(),
            time: 0.0,
            params: [0.0; 4],
            opacity: 0.0,
        }],
    };
    let frame = gpu.render_frame_gpu(
        &scene,
        &FrameConfig::new(16, 16, 0, 30.0),
        |_view, _width, _height| {},
    );
    let stream = gpu.render_stream_gpu(
        1,
        &|_frame| Ok(scene.clone()),
        &|frame| FrameConfig::new(16, 16, frame, 30.0),
        |_frame, _view, _width, _height| {},
    );
    for (path, result) in [("render_frame_gpu", frame), ("render_stream_gpu", stream)] {
        let error = result.expect_err(path).to_string();
        assert!(error.contains("shader does not compile"), "{path}: {error}");
    }
}

#[test]
fn render_stats_distinguish_gpu_and_cpu_fallback_frames() {
    let Ok(backend) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping render stats test");
        return;
    };
    let config = FrameConfig::new(64, 64, 0, 30.0);
    let gpu_scene = Scene {
        nodes: vec![SceneNode::Rect {
            x: 0.0,
            y: 0.0,
            w: 64.0,
            h: 64.0,
            fill: Color::WHITE,
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        }],
    };
    // Keep the asset inline so the texture upload test is hermetic.
    let fallback_scene = Scene {
            nodes: vec![SceneNode::Image {
                src: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=".into(),
                x: 0.0,
                y: 0.0,
                w: 64.0,
                h: 64.0,
                fit: crate::scene::ImageFit::Fill,
                opacity: 1.0,
            }],
        };
    backend.render_frame(&gpu_scene, &config).unwrap();
    backend.render_frame(&fallback_scene, &config).unwrap();
    assert_eq!(
        backend.render_stats(),
        WgpuRenderStats {
            gpu_frames: 2,
            cpu_fallback_frames: 0,
            texture_cache_hits: 0,
            texture_cache_misses: 1,
        }
    );
    assert!(backend.render_stats().cpu_fallback_ratio().abs() < f64::EPSILON);
}

#[test]
fn gpu_image_matches_cpu_for_fill_and_preserves_draw_order() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping image parity test");
        return;
    };
    let scene = Scene {
            nodes: vec![
                SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 32.0,
                    fill: Color::rgb(0, 0, 255),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                },
                SceneNode::Image {
                    src: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=".into(),
                    x: 8.0,
                    y: 8.0,
                    w: 16.0,
                    h: 16.0,
                    fit: ImageFit::Fill,
                    opacity: 0.5,
                },
            ],
        };
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let _second_gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let mut equivalent_source_scene = scene.clone();
    if let SceneNode::Image { src, .. } = &mut equivalent_source_scene.nodes[1] {
        *src = format!("  {src}  ");
    }
    let _third_gpu_image = gpu.render_frame(&equivalent_source_scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::headless()
        .render_frame(&scene, &config)
        .unwrap();
    assert_eq!(gpu.gpu_image_cache_len(), 1);
    assert_eq!(gpu.gpu_texture_uploads(), 1);
    assert_eq!(gpu.gpu_texture_upload_bytes(), 4);
    assert!(gpu_image.get_pixel(16, 16)[3] > 0);
    assert_eq!(gpu_image.get_pixel(2, 2), cpu_image.get_pixel(2, 2));
    let mean_error = gpu_image
        .pixels()
        .zip(cpu_image.pixels())
        .map(|(gpu, cpu)| {
            (0..4)
                .map(|channel| {
                    (i16::from(gpu[channel]) - i16::from(cpu[channel])).unsigned_abs() as u64
                })
                .sum::<u64>()
        })
        .sum::<u64>() as f64
        / (config.width * config.height * 4) as f64;
    assert!(
        mean_error < 12.0,
        "GPU/CPU image mean error was {mean_error}"
    );
}

#[test]
fn gpu_image_fits_match_cpu_for_all_modes() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping image fit parity test");
        return;
    };
    let path =
        std::env::temp_dir().join(format!("rust-motion-image-fit-{}.png", std::process::id()));
    let mut source = image::RgbaImage::new(2, 1);
    source.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
    source.put_pixel(1, 0, image::Rgba([0, 0, 255, 255]));
    source.save(&path).unwrap();
    let fits = [
        ImageFit::Cover,
        ImageFit::Contain,
        ImageFit::Fill,
        ImageFit::None,
        ImageFit::ScaleDown,
    ];
    let config = FrameConfig::new(64, 64, 0, 30.0);
    for fit in fits {
        let scene = Scene {
            nodes: vec![SceneNode::Image {
                src: path.to_string_lossy().into_owned(),
                x: 8.0,
                y: 8.0,
                w: 48.0,
                h: 48.0,
                fit,
                opacity: 1.0,
            }],
        };
        let gpu_image = gpu.render_frame(&scene, &config).unwrap();
        let cpu_image = TinySkiaBackend::new()
            .render_frame(&scene, &config)
            .unwrap();
        let mean_error: f64 = gpu_image
            .pixels()
            .zip(cpu_image.pixels())
            .map(|(a, b)| {
                (0..4)
                    .map(|channel| {
                        (i16::from(a[channel]) - i16::from(b[channel])).unsigned_abs() as u64
                    })
                    .sum::<u64>()
            })
            .sum::<u64>() as f64
            / (64 * 64 * 4) as f64;
        assert!(
            mean_error < 18.0,
            "GPU/CPU {fit:?} mean error was {mean_error}"
        );
    }
    // `none` must keep the natural image size even when it is larger than
    // the destination box. This exercises target clipping and catches a
    // top-left crop masquerading as a centered natural-size draw.
    let oversized_path = std::env::temp_dir().join(format!(
        "rust-motion-image-fit-oversized-{}.png",
        std::process::id()
    ));
    let mut oversized = image::RgbaImage::new(80, 40);
    for (x, y, pixel) in oversized.enumerate_pixels_mut() {
        *pixel = if x < 40 && y < 20 {
            image::Rgba([255, 0, 0, 255])
        } else if x >= 40 && y < 20 {
            image::Rgba([0, 255, 0, 255])
        } else if x < 40 {
            image::Rgba([0, 0, 255, 255])
        } else {
            image::Rgba([255, 255, 0, 255])
        };
    }
    oversized.save(&oversized_path).unwrap();
    let oversized_scene = Scene {
        nodes: vec![SceneNode::Image {
            src: oversized_path.to_string_lossy().into_owned(),
            x: 8.0,
            y: 8.0,
            w: 48.0,
            h: 24.0,
            fit: ImageFit::None,
            opacity: 1.0,
        }],
    };
    let gpu_image = gpu.render_frame(&oversized_scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&oversized_scene, &config)
        .unwrap();
    let mean_error: f64 = gpu_image
        .pixels()
        .zip(cpu_image.pixels())
        .map(|(a, b)| {
            (0..4)
                .map(|channel| {
                    (i16::from(a[channel]) - i16::from(b[channel])).unsigned_abs() as u64
                })
                .sum::<u64>()
        })
        .sum::<u64>() as f64
        / (64 * 64 * 4) as f64;
    assert!(
        mean_error < 18.0,
        "GPU/CPU oversized none error was {mean_error}"
    );
    let _ = std::fs::remove_file(oversized_path);
    let _ = std::fs::remove_file(path);
}

#[test]
fn gpu_image_transform_and_opacity_match_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping transformed image parity test");
        return;
    };
    let path = std::env::temp_dir().join(format!(
        "rust-motion-image-transform-{}.png",
        std::process::id()
    ));
    let mut source = image::RgbaImage::new(2, 2);
    for pixel in source.pixels_mut() {
        *pixel = image::Rgba([255, 32, 64, 255]);
    }
    source.save(&path).unwrap();
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 64.0,
                h: 64.0,
                fill: Color::rgb(10, 20, 30),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Group {
                transform: crate::scene::Transform2D::rotate(17.0).with_translate(12.0, 8.0),
                opacity: 0.55,
                children: vec![SceneNode::Image {
                    src: path.to_string_lossy().into_owned(),
                    x: 12.0,
                    y: 12.0,
                    w: 32.0,
                    h: 24.0,
                    fit: ImageFit::Contain,
                    opacity: 0.8,
                }],
            },
        ],
    };
    let config = FrameConfig::new(64, 64, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    let mean_error: f64 = gpu_image
        .pixels()
        .zip(cpu_image.pixels())
        .map(|(a, b)| {
            (0..4)
                .map(|channel| {
                    (i16::from(a[channel]) - i16::from(b[channel])).unsigned_abs() as u64
                })
                .sum::<u64>()
        })
        .sum::<u64>() as f64
        / (64 * 64 * 4) as f64;
    assert!(
        mean_error < 18.0,
        "GPU/CPU transformed image mean error was {mean_error}"
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn gpu_text_uses_gpu_texture_path() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping text GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Text {
            x: 4.0,
            y: 24.0,
            content: "GPU text".into(),
            font_size: 18.0,
            color: Color::WHITE,
            font_weight: 400,
            font_sources: Vec::new(),
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let image = gpu
        .render_frame(&scene, &FrameConfig::new(96, 32, 0, 30.0))
        .unwrap();
    let cpu = TinySkiaBackend::new()
        .render_frame(&scene, &FrameConfig::new(96, 32, 0, 30.0))
        .unwrap();
    let generation = gpu.text_atlas_cache_generation();
    let first_upload_bytes = gpu.text_atlas_upload_bytes();
    let same = gpu
        .render_frame(&scene, &FrameConfig::new(96, 32, 0, 30.0))
        .unwrap();
    assert_eq!(gpu.text_atlas_cache_generation(), generation);
    assert_eq!(gpu.text_atlas_upload_bytes(), first_upload_bytes);
    assert_eq!(
        same.pixels().collect::<Vec<_>>(),
        image.pixels().collect::<Vec<_>>(),
        "reusing an unchanged atlas must preserve the rendered pixels"
    );
    let updated_scene = Scene {
        nodes: vec![SceneNode::Text {
            x: 4.0,
            y: 24.0,
            content: "atlas update".into(),
            font_size: 18.0,
            color: Color::WHITE,
            font_weight: 400,
            font_sources: Vec::new(),
        }],
    };
    let second = gpu
        .render_frame(&updated_scene, &FrameConfig::new(96, 32, 1, 30.0))
        .unwrap();
    assert_eq!(gpu.render_stats().gpu_frames, 3);
    assert_eq!(gpu.text_atlas_full_uploads(), 1);
    assert!(gpu.text_atlas_dirty_uploads() >= 1);
    assert_eq!(
        gpu.text_atlas_upload_bytes(),
        gpu.text_atlas_full_upload_bytes() + gpu.text_atlas_dirty_upload_bytes()
    );
    assert!(gpu.text_atlas_dirty_upload_bytes() < gpu.text_atlas_full_upload_bytes());
    assert!(image.pixels().any(|pixel| pixel[3] > 0));
    assert!(second.pixels().any(|pixel| pixel[3] > 0));
    assert!(gpu.text_atlas_cache_generation().unwrap() > generation.unwrap());
    let second_upload_bytes = gpu.text_atlas_upload_bytes();
    assert!(second_upload_bytes > first_upload_bytes);
    assert!(second_upload_bytes - first_upload_bytes < 2048 * 2048);
    let alpha_error: u64 = image
        .pixels()
        .zip(cpu.pixels())
        .map(|(gpu, cpu)| (i16::from(gpu[3]) - i16::from(cpu[3])).unsigned_abs() as u64)
        .sum();
    let mean_alpha_error = alpha_error as f64 / (96 * 32) as f64;
    assert!(
        mean_alpha_error < 12.0,
        "GPU/CPU text alpha mean error was {mean_alpha_error}"
    );
}

#[test]
fn gpu_text_unicode_and_weight_use_distinct_atlas_entries() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping Unicode text test");
        return;
    };
    let regular = Scene {
        nodes: vec![SceneNode::Text {
            x: 4.0,
            y: 30.0,
            content: "한글 日本語 العربية 😀".into(),
            font_size: 20.0,
            color: Color::WHITE,
            font_weight: 400,
            font_sources: Vec::new(),
        }],
    };
    let bold = Scene {
        nodes: vec![SceneNode::Text {
            x: 4.0,
            y: 30.0,
            content: "한글 日本語 العربية 😀".into(),
            font_size: 20.0,
            color: Color::WHITE,
            font_weight: 700,
            font_sources: Vec::new(),
        }],
    };
    let config = FrameConfig::new(192, 48, 0, 30.0);
    let regular_gpu = gpu.render_frame(&regular, &config).unwrap();
    let regular_cpu = TinySkiaBackend::new()
        .render_frame(&regular, &config)
        .unwrap();
    let bold_gpu = gpu.render_frame(&bold, &config).unwrap();
    let bold_cpu = TinySkiaBackend::new().render_frame(&bold, &config).unwrap();
    assert!(regular_gpu.pixels().any(|pixel| pixel[3] > 0));
    assert!(bold_gpu.pixels().any(|pixel| pixel[3] > 0));
    for (gpu_image, cpu_image) in [(&regular_gpu, &regular_cpu), (&bold_gpu, &bold_cpu)] {
        let mean_alpha_error = gpu_image
            .pixels()
            .zip(cpu_image.pixels())
            .map(|(gpu, cpu)| (i16::from(gpu[3]) - i16::from(cpu[3])).unsigned_abs() as u64)
            .sum::<u64>() as f64
            / (192 * 48) as f64;
        assert!(
            mean_alpha_error < 14.0,
            "Unicode alpha error: {mean_alpha_error}"
        );
    }
    assert_ne!(
        regular_gpu.pixels().collect::<Vec<_>>(),
        bold_gpu.pixels().collect::<Vec<_>>()
    );
    assert!(gpu.text_atlas_upload_bytes() > 0);
}

#[test]
fn gpu_vignette_filter_matches_cpu_layer_falloff() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping vignette GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![crate::scene::SceneFilter::Vignette {
                offset: 0.1,
                darkness: 0.8,
                roundness: 0.5,
            }],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 64.0,
                h: 64.0,
                fill: Color::rgba(220, 120, 40, 255),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(64, 64, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    let center = gpu_image.get_pixel(32, 32);
    let corner = gpu_image.get_pixel(1, 1);
    assert!(center[0] > corner[0]);
    let cpu_center = cpu_image.get_pixel(32, 32);
    let cpu_corner = cpu_image.get_pixel(1, 1);
    let attenuation_error: f64 = (0..3)
        .map(|channel| {
            let gpu_ratio = f64::from(corner[channel]) / f64::from(center[channel].max(1));
            let cpu_ratio = f64::from(cpu_corner[channel]) / f64::from(cpu_center[channel].max(1));
            (gpu_ratio - cpu_ratio).abs()
        })
        .sum::<f64>()
        / 3.0;
    assert!(
        attenuation_error < 0.03,
        "GPU/CPU vignette attenuation error was {attenuation_error}"
    );
}

#[test]
fn gpu_multiply_layer_uses_blend_pipeline_and_linear_cpu_reference() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping multiply GPU test");
        return;
    };
    let mut scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 16.0,
                h: 16.0,
                fill: Color::rgb(128, 96, 64),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 0.5,
                blend_mode: crate::scene::BlendMode::Multiply,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![],
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 16.0,
                    h: 16.0,
                    fill: Color::rgb(64, 160, 192),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(16, 16, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    let gpu_pixel = gpu_image.get_pixel(8, 8);
    let cpu_pixel = cpu_image.get_pixel(8, 8);
    for channel in 0..3 {
        let expected = f32::from(cpu_pixel[channel]);
        assert!(
            (f32::from(gpu_pixel[channel]) - expected).abs() < 4.0,
            "channel {channel}: GPU {:?}, CPU {:?}, expected linear {expected}",
            gpu_pixel,
            cpu_pixel
        );
    }
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);

    let set_blend_mode = |scene: &mut Scene, mode| {
        let SceneNode::Layer { blend_mode, .. } = &mut scene.nodes[1] else {
            unreachable!("blend test scene lost its layer");
        };
        *blend_mode = mode;
    };
    set_blend_mode(&mut scene, crate::scene::BlendMode::Screen);
    assert!(gpu_supports_scene(&scene));
    let screen_image = gpu.render_frame(&scene, &config).unwrap();
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
    assert_ne!(screen_image.get_pixel(8, 8), gpu_pixel);

    set_blend_mode(&mut scene, crate::scene::BlendMode::Darken);
    let darken_image = gpu.render_frame(&scene, &config).unwrap();
    set_blend_mode(&mut scene, crate::scene::BlendMode::Lighten);
    let lighten_image = gpu.render_frame(&scene, &config).unwrap();
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
    assert_ne!(darken_image.get_pixel(8, 8), lighten_image.get_pixel(8, 8));

    let SceneNode::Layer {
        blend_mode,
        mask,
        mask_mode,
        filters,
        ..
    } = &mut scene.nodes[1]
    else {
        unreachable!("blend test scene lost its layer");
    };
    *blend_mode = crate::scene::BlendMode::Multiply;
    *mask_mode = crate::scene::MaskMode::Luminance;
    *filters = vec![crate::scene::SceneFilter::Opacity { amount: 0.75 }];
    *mask = Some(vec![
        SceneNode::Rect {
            x: 2.0,
            y: 2.0,
            w: 4.0,
            h: 12.0,
            fill: Color::rgb(128, 128, 128),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        },
        SceneNode::Rect {
            x: 10.0,
            y: 2.0,
            w: 4.0,
            h: 12.0,
            fill: Color::WHITE,
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        },
    ]);
    assert!(gpu_supports_scene(&scene));
    let gpu_masked = gpu.render_frame(&scene, &config).unwrap();
    let cpu_masked = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
    for &(x, y) in &[(4, 8), (11, 8), (8, 8), (1, 1)] {
        for channel in 0..4 {
            assert!(
                (i16::from(gpu_masked.get_pixel(x, y)[channel])
                    - i16::from(cpu_masked.get_pixel(x, y)[channel]))
                .abs()
                    <= 5,
                "masked blend mismatch at ({x},{y}) channel {channel}: GPU {:?}, CPU {:?}",
                gpu_masked.get_pixel(x, y),
                cpu_masked.get_pixel(x, y)
            );
        }
    }
}

#[test]
fn gpu_invert_filter_uses_gpu_layer_path() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping invert GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![crate::scene::SceneFilter::Invert { amount: 1.0 }],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 16.0,
                h: 16.0,
                fill: Color::rgb(255, 0, 0),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let image = gpu
        .render_frame(&scene, &FrameConfig::new(16, 16, 0, 30.0))
        .unwrap();
    let pixel = image.get_pixel(8, 8);
    eprintln!("invert pixel={pixel:?}");
    assert!(pixel[0] < 8 && pixel[1] > 247 && pixel[2] > 247);
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn gpu_hue_rotate_filter_uses_gpu_layer_path() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping hue rotate GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![crate::scene::SceneFilter::HueRotate { degrees: 120.0 }],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 16.0,
                h: 16.0,
                fill: Color::rgb(255, 0, 0),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let image = gpu
        .render_frame(&scene, &FrameConfig::new(16, 16, 0, 30.0))
        .unwrap();
    let pixel = image.get_pixel(8, 8);
    assert!(
        pixel[0] < 8 && pixel[1] > 247 && pixel[2] < 8,
        "pixel={pixel:?}"
    );
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn gpu_tint_filter_matches_cpu_for_opaque_rect() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping tint GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![crate::scene::SceneFilter::Tint {
                color: [0, 0, 255, 255],
                amount: 0.5,
            }],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 16.0,
                h: 16.0,
                fill: Color::rgb(255, 0, 0),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(16, 16, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    let gpu_pixel = gpu_image.get_pixel(8, 8);
    let cpu_pixel = cpu_image.get_pixel(8, 8);
    for channel in 0..4 {
        assert!(
            (i32::from(gpu_pixel[channel]) - i32::from(cpu_pixel[channel])).abs() <= 2,
            "channel {channel}: GPU {:?}, CPU {:?}",
            gpu_pixel,
            cpu_pixel
        );
    }
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn gpu_duotone_filter_matches_cpu_for_opaque_rect() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping duotone GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![crate::scene::SceneFilter::Duotone {
                primary: [0, 0, 0, 255],
                secondary: [255, 255, 255, 255],
            }],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 16.0,
                h: 16.0,
                fill: Color::rgb(255, 0, 0),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(16, 16, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    let gpu_pixel = gpu_image.get_pixel(8, 8);
    let cpu_pixel = cpu_image.get_pixel(8, 8);
    for channel in 0..4 {
        assert!(
            (i32::from(gpu_pixel[channel]) - i32::from(cpu_pixel[channel])).abs() <= 2,
            "channel {channel}: GPU {:?}, CPU {:?}",
            gpu_pixel,
            cpu_pixel
        );
    }
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn gpu_color_grading_filter_matches_cpu_for_opaque_rect() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping color grading GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![crate::scene::SceneFilter::ColorGrading {
                contrast: 1.2,
                saturation: 0.7,
                gamma: 1.3,
                tint: Some([20, 40, 80, 64]),
            }],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 16.0,
                h: 16.0,
                fill: Color::rgb(200, 80, 30),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(16, 16, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    let gpu_pixel = gpu_image.get_pixel(8, 8);
    let cpu_pixel = cpu_image.get_pixel(8, 8);
    for channel in 0..4 {
        assert!(
            (i32::from(gpu_pixel[channel]) - i32::from(cpu_pixel[channel])).abs() <= 2,
            "channel {channel}: GPU {:?}, CPU {:?}",
            gpu_pixel,
            cpu_pixel
        );
    }
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn gpu_invert_filter_chain_composes_amounts_in_order() {
    let filters = [
        crate::scene::SceneFilter::Invert { amount: 0.25 },
        crate::scene::SceneFilter::Invert { amount: 0.5 },
    ];
    let (_, _, _, _, _, amount, _) = gpu_layer_effects(&filters, 1.0).unwrap();
    assert!((amount - 0.5).abs() < f32::EPSILON);
}

#[test]
fn gpu_non_normal_blends_accept_opacity_only_filters() {
    assert!(gpu_blend_layer_filters_supported(&[]));
    assert!(gpu_blend_layer_filters_supported(&[
        crate::scene::SceneFilter::Opacity { amount: 0.5 },
    ]));
    assert!(!gpu_blend_layer_filters_supported(&[
        crate::scene::SceneFilter::Brightness { amount: 1.1 },
    ]));
}

#[test]
fn gpu_color_grading_does_not_claim_mixed_color_filter_order() {
    let filters = [
        crate::scene::SceneFilter::Brightness { amount: 1.2 },
        crate::scene::SceneFilter::ColorGrading {
            contrast: 1.1,
            saturation: 0.9,
            gamma: 1.2,
            tint: None,
        },
    ];
    assert!(gpu_layer_effects(&filters, 1.0).is_none());
}

#[test]
fn gpu_image_multiply_layer_matches_cpu_for_srgb_texture_and_alpha() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping image blend test");
        return;
    };
    let image_src = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 16.0,
                h: 16.0,
                fill: Color::rgb(180, 120, 80),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 0.5,
                blend_mode: crate::scene::BlendMode::Multiply,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![],
                shadow: None,
                children: vec![SceneNode::Image {
                    src: image_src.into(),
                    x: 0.0,
                    y: 0.0,
                    w: 16.0,
                    h: 16.0,
                    fit: crate::scene::ImageFit::Fill,
                    opacity: 1.0,
                }],
            },
        ],
    };
    assert!(!gpu_supports_scene(&scene));
    let config = FrameConfig::new(16, 16, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    let gpu_pixel = gpu_image.get_pixel(8, 8);
    let cpu_pixel = cpu_image.get_pixel(8, 8);
    assert_eq!(gpu_pixel, cpu_pixel);
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
    assert_eq!(gpu.cpu_island_frames(), 0);
}

#[test]
fn gpu_native_text_stream_reuses_atlas_without_readback() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping native text stream test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Text {
            x: 8.0,
            y: 32.0,
            content: "native atlas stream".into(),
            font_size: 24.0,
            color: Color::WHITE,
            font_weight: 400,
            font_sources: Vec::new(),
        }],
    };
    let mut delivered = Vec::new();
    gpu.render_stream_gpu(
        3,
        &|_frame| Ok(scene.clone()),
        &|frame| FrameConfig::new(128, 48, frame, 30.0),
        |frame, _view, width, height| delivered.push((frame, width, height)),
    )
    .unwrap();
    assert_eq!(delivered, vec![(0, 128, 48), (1, 128, 48), (2, 128, 48)]);
    assert_eq!(gpu.render_stats().gpu_frames, 3);
    assert!(gpu.text_atlas_upload_bytes() > 0);
    let upload_bytes = gpu.text_atlas_upload_bytes();
    assert_eq!(gpu.text_atlas_cache_misses(), 1);
    assert!(gpu.text_atlas_cache_hits() >= 2);
    gpu.render_stream_gpu(
        3,
        &|_frame| Ok(scene.clone()),
        &|frame| FrameConfig::new(128, 48, frame, 30.0),
        |_frame, _view, _width, _height| {},
    )
    .unwrap();
    assert_eq!(gpu.text_atlas_upload_bytes(), upload_bytes);
    assert!(gpu.text_atlas_cache_hits() >= 5);
}

#[test]
fn gpu_lottie_frame_is_uploaded_and_composited_as_a_texture() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping Lottie GPU test");
        return;
    };
    let dir = std::env::temp_dir().join(format!("rust-motion-wgpu-lottie-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let source = dir.join("pulse.json");
    std::fs::write(
            &source,
            r#"{"v":"5.5.7","fr":30,"ip":0,"op":30,"w":32,"h":32,"ddd":0,"assets":[],"layers":[{"ddd":0,"ind":1,"ty":4,"nm":"shape","sr":1,"ks":{"o":{"a":0,"k":100},"r":{"a":0,"k":0},"p":{"a":0,"k":[16,16,0]},"a":{"a":0,"k":[0,0,0]},"s":{"a":0,"k":[100,100,100]}},"ao":0,"shapes":[{"ty":"el","p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[20,20]}},{"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100},"r":1}],"ip":0,"op":30,"st":0,"bm":0}]}"#,
        )
        .unwrap();
    let scene = Scene {
        nodes: vec![SceneNode::Lottie {
            src: source.display().to_string(),
            time: 0.0,
            x: 0.0,
            y: 0.0,
            w: 32.0,
            h: 32.0,
            playback_rate: 1.0,
            loop_behavior: crate::gif_cache::LoopBehavior::Loop,
            opacity: 1.0,
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let image = gpu
        .render_frame(&scene, &FrameConfig::new(32, 32, 0, 30.0))
        .unwrap();
    let cpu = TinySkiaBackend::new()
        .render_frame(&scene, &FrameConfig::new(32, 32, 0, 30.0))
        .unwrap();
    assert!(image.pixels().any(|pixel| pixel[3] > 0));
    assert_eq!(gpu.gpu_texture_uploads(), 1);
    let mean_error = image
        .pixels()
        .zip(cpu.pixels())
        .map(|(gpu, cpu)| {
            (0..4)
                .map(|channel| {
                    (i16::from(gpu[channel]) - i16::from(cpu[channel])).unsigned_abs() as u64
                })
                .sum::<u64>()
        })
        .sum::<u64>() as f64
        / (32 * 32 * 4) as f64;
    assert!(
        mean_error < 18.0,
        "Lottie GPU/CPU mean error was {mean_error}"
    );
    let second = gpu
        .render_frame(&scene, &FrameConfig::new(32, 32, 0, 30.0))
        .unwrap();
    assert_eq!(gpu.gpu_texture_uploads(), 1);
    assert_eq!(
        image.pixels().collect::<Vec<_>>(),
        second.pixels().collect::<Vec<_>>()
    );
    let mut next_frame = scene.clone();
    let SceneNode::Lottie { time, .. } = &mut next_frame.nodes[0] else {
        unreachable!("Lottie scene lost its root node");
    };
    *time = 1.0 / 30.0;
    let next = gpu
        .render_frame(&next_frame, &FrameConfig::new(32, 32, 1, 30.0))
        .unwrap();
    assert!(next.pixels().any(|pixel| pixel[3] > 0));
    assert_eq!(gpu.gpu_texture_uploads(), 2);
    let composited = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(0, 0, 255),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 0.5,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![crate::scene::SceneFilter::Brightness { amount: 0.8 }],
                shadow: None,
                children: vec![SceneNode::Lottie {
                    src: source.display().to_string(),
                    time: 0.0,
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 32.0,
                    playback_rate: 1.0,
                    loop_behavior: crate::gif_cache::LoopBehavior::Loop,
                    opacity: 1.0,
                }],
            },
        ],
    };
    let composited_gpu = gpu
        .render_frame(&composited, &FrameConfig::new(32, 32, 0, 30.0))
        .unwrap();
    let composited_cpu = TinySkiaBackend::new()
        .render_frame(&composited, &FrameConfig::new(32, 32, 0, 30.0))
        .unwrap();
    let composite_error = composited_gpu
        .pixels()
        .zip(composited_cpu.pixels())
        .map(|(gpu, cpu)| {
            (0..4)
                .map(|channel| {
                    (i16::from(gpu[channel]) - i16::from(cpu[channel])).unsigned_abs() as u64
                })
                .sum::<u64>()
        })
        .sum::<u64>() as f64
        / (32 * 32 * 4) as f64;
    assert!(
        composite_error < 18.0,
        "Lottie layer opacity/draw-order mean error was {composite_error}"
    );
    assert!(composited_gpu.get_pixel(16, 16)[3] > 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gpu_brightness_filter_matches_cpu_for_normal_layer() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping brightness GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::BLACK,
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![crate::scene::SceneFilter::Brightness { amount: 0.5 }],
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 8.0,
                    y: 8.0,
                    w: 16.0,
                    h: 16.0,
                    fill: Color::WHITE,
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    let mean_error: f64 = gpu_image
        .pixels()
        .zip(cpu_image.pixels())
        .map(|(a, b)| {
            (0..4)
                .map(|channel| {
                    (i16::from(a[channel]) - i16::from(b[channel])).unsigned_abs() as u64
                })
                .sum::<u64>()
        })
        .sum::<u64>() as f64
        / (32 * 32 * 4) as f64;
    assert!(
        mean_error < 2.0,
        "GPU/CPU brightness mean error was {mean_error}"
    );
}

#[test]
fn gpu_grayscale_and_contrast_filters_match_cpu_for_normal_layer() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping grayscale GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![
                crate::scene::SceneFilter::Grayscale { amount: 1.0 },
                crate::scene::SceneFilter::Contrast { factor: 1.5 },
            ],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 8.0,
                y: 8.0,
                w: 16.0,
                h: 16.0,
                fill: Color::rgb(220, 40, 80),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    let gpu_center = gpu_image.get_pixel(16, 16);
    let cpu_center = cpu_image.get_pixel(16, 16);
    assert_eq!(gpu_center[0], gpu_center[1]);
    assert_eq!(gpu_center[1], gpu_center[2]);
    assert!(
        (i16::from(gpu_center[0]) - i16::from(cpu_center[0])).abs() <= 2,
        "GPU/CPU grayscale center mismatch: {gpu_center:?} vs {cpu_center:?}"
    );
}

#[test]
fn gpu_saturation_filter_matches_cpu_for_normal_layer() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping saturation GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![crate::scene::SceneFilter::Saturation { factor: 0.5 }],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 8.0,
                y: 8.0,
                w: 16.0,
                h: 16.0,
                fill: Color::rgb(220, 40, 80),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_center = gpu
        .render_frame(&scene, &config)
        .unwrap()
        .get_pixel(16, 16)
        .to_owned();
    let cpu_center = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap()
        .get_pixel(16, 16)
        .to_owned();
    for channel in 0..3 {
        assert!(
            (i16::from(gpu_center[channel]) - i16::from(cpu_center[channel])).abs() <= 2,
            "GPU/CPU saturation channel {channel} mismatch: {gpu_center:?} vs {cpu_center:?}"
        );
    }
}

#[test]
fn gpu_opaque_alpha_rect_mask_matches_cpu_layer_clip() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping alpha mask GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(0, 0, 255),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: Some(vec![
                    SceneNode::Rect {
                        x: 4.0,
                        y: 0.0,
                        w: 6.0,
                        h: 32.0,
                        fill: Color::WHITE,
                        stroke: None,
                        stroke_width: 0.0,
                        corner_radius: 0.0,
                    },
                    SceneNode::Rect {
                        x: 22.0,
                        y: 0.0,
                        w: 6.0,
                        h: 32.0,
                        fill: Color::WHITE,
                        stroke: None,
                        stroke_width: 0.0,
                        corner_radius: 0.0,
                    },
                ]),
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: Vec::new(),
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 32.0,
                    fill: Color::rgb(255, 0, 0),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    let mean_error: f64 = gpu_image
        .pixels()
        .zip(cpu_image.pixels())
        .map(|(a, b)| {
            (0..4)
                .map(|channel| {
                    (i16::from(a[channel]) - i16::from(b[channel])).unsigned_abs() as u64
                })
                .sum::<u64>()
        })
        .sum::<u64>() as f64
        / (32 * 32 * 4) as f64;
    assert!(
        mean_error < 2.0,
        "GPU/CPU alpha mask mean error was {mean_error}"
    );
    assert_eq!(gpu_image.get_pixel(7, 16), cpu_image.get_pixel(7, 16));
    assert_eq!(gpu_image.get_pixel(16, 16), cpu_image.get_pixel(16, 16));
}

#[test]
fn gpu_grayscale_luminance_rect_mask_matches_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping luminance mask GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: Some(vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(128, 128, 128),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }]),
            mask_mode: crate::scene::MaskMode::Luminance,
            filters: Vec::new(),
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(255, 0, 0),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_pixel = gpu
        .render_frame(&scene, &config)
        .unwrap()
        .get_pixel(16, 16)
        .to_owned();
    let cpu_pixel = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap()
        .get_pixel(16, 16)
        .to_owned();
    for channel in 0..4 {
        assert!(
            (i16::from(gpu_pixel[channel]) - i16::from(cpu_pixel[channel])).abs() <= 2,
            "GPU/CPU luminance mask mismatch: {gpu_pixel:?} vs {cpu_pixel:?}"
        );
    }
}

#[test]
fn gpu_translucent_alpha_rect_mask_matches_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping translucent mask GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(0, 0, 255),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: Some(vec![SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 32.0,
                    fill: Color::rgba(255, 255, 255, 128),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }]),
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: Vec::new(),
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 32.0,
                    fill: Color::rgb(255, 0, 0),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    for channel in 0..4 {
        assert!(
            (i16::from(gpu_image.get_pixel(16, 16)[channel])
                - i16::from(cpu_image.get_pixel(16, 16)[channel]))
            .abs()
                <= 2,
            "GPU/CPU translucent mask mismatch: {:?} vs {:?}",
            gpu_image.get_pixel(16, 16),
            cpu_image.get_pixel(16, 16)
        );
    }
}

#[test]
fn gpu_circle_alpha_mask_matches_cpu_at_stable_pixels() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping circle mask GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: Some(vec![SceneNode::Circle {
                cx: 16.0,
                cy: 16.0,
                r: 10.0,
                fill: Color::WHITE,
                stroke: None,
                stroke_width: 0.0,
            }]),
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: Vec::new(),
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(255, 0, 0),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    for (x, y) in [(16, 16), (1, 1)] {
        assert_eq!(gpu_image.get_pixel(x, y), cpu_image.get_pixel(x, y));
    }
}

#[test]
fn gpu_rounded_rect_alpha_mask_matches_cpu_at_stable_pixels() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping rounded mask GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: Some(vec![SceneNode::Rect {
                x: 4.0,
                y: 4.0,
                w: 24.0,
                h: 24.0,
                fill: Color::WHITE,
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 6.0,
            }]),
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: Vec::new(),
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(255, 0, 0),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    for (x, y) in [(16, 16), (1, 1)] {
        assert_eq!(gpu_image.get_pixel(x, y), cpu_image.get_pixel(x, y));
    }
}

#[test]
fn gpu_layer_clip_rect_matches_cpu_at_stable_pixels() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping layer clip GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: Some(crate::scene::ClipRegion::Rect {
                x: 4.0,
                y: 4.0,
                w: 24.0,
                h: 24.0,
                corner_radius: 0.0,
            }),
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: Vec::new(),
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(255, 0, 0),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    assert_eq!(gpu_image.get_pixel(16, 16), cpu_image.get_pixel(16, 16));
    assert_eq!(gpu_image.get_pixel(1, 1), cpu_image.get_pixel(1, 1));
}

#[test]
fn gpu_path_clip_uses_intermediate_mask_texture() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping path clip GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: Some(crate::scene::ClipRegion::Path {
                d: "M 4 4 L 28 4 L 16 28 Z".into(),
            }),
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: Vec::new(),
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(255, 0, 0),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    for (x, y) in [(16, 10), (16, 20), (2, 2)] {
        assert_eq!(gpu_image.get_pixel(x, y), cpu_image.get_pixel(x, y));
    }
}

#[test]
fn gpu_path_alpha_mask_uses_intermediate_mask_texture() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping path alpha mask GPU test");
        return;
    };
    let mut scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(40, 80, 160),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: crate::scene::BlendMode::Multiply,
                clip: None,
                mask: Some(vec![SceneNode::Path {
                    d: "M 4 4 L 28 4 L 16 28 Z".into(),
                    fill: Some(Color::rgb(128, 128, 128)),
                    stroke: None,
                    stroke_width: 0.0,
                    opacity: 1.0,
                }]),
                mask_mode: crate::scene::MaskMode::Luminance,
                filters: Vec::new(),
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 32.0,
                    fill: Color::rgb(255, 0, 0),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };
    let config = FrameConfig::new(32, 32, 0, 30.0);
    for blend_mode in [crate::scene::BlendMode::Multiply] {
        let SceneNode::Layer {
            blend_mode: mode, ..
        } = &mut scene.nodes[1]
        else {
            unreachable!("path mask test lost its layer");
        };
        *mode = blend_mode;
        assert!(gpu_supports_scene(&scene));
        let gpu_image = gpu.render_frame(&scene, &config).unwrap();
        let cpu_image = TinySkiaBackend::new()
            .render_frame(&scene, &config)
            .unwrap();
        for (x, y) in [(16, 10), (16, 20), (2, 2)] {
            for channel in 0..4 {
                assert!(
                        (i16::from(gpu_image.get_pixel(x, y)[channel])
                            - i16::from(cpu_image.get_pixel(x, y)[channel]))
                        .abs()
                            <= 5,
                        "GPU/CPU path luminance mask mismatch for {blend_mode:?} at ({x},{y}) channel {channel}: {:?} vs {:?}",
                        gpu_image.get_pixel(x, y),
                        cpu_image.get_pixel(x, y)
                    );
            }
        }
        assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
    }
}

#[test]
fn gpu_path_stroke_mask_uses_intermediate_mask_texture() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping path stroke mask GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(40, 80, 160),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: crate::scene::BlendMode::Multiply,
                clip: None,
                mask: Some(vec![SceneNode::Path {
                    d: "M 4 16 L 28 16".into(),
                    fill: None,
                    stroke: Some(Color::rgb(128, 128, 128)),
                    stroke_width: 4.0,
                    opacity: 1.0,
                }]),
                mask_mode: crate::scene::MaskMode::Luminance,
                filters: Vec::new(),
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 32.0,
                    fill: Color::rgb(255, 0, 0),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    for (x, y) in [(16, 16), (16, 10), (2, 2)] {
        for channel in 0..4 {
            assert!(
                    (i16::from(gpu_image.get_pixel(x, y)[channel])
                        - i16::from(cpu_image.get_pixel(x, y)[channel]))
                    .abs()
                        <= 5,
                    "GPU/CPU path stroke luminance mismatch at ({x},{y}) channel {channel}: {:?} vs {:?}",
                    gpu_image.get_pixel(x, y),
                    cpu_image.get_pixel(x, y)
                );
        }
    }
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn gpu_layer_clip_and_mask_use_intersection() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping combined clip/mask GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: Some(crate::scene::ClipRegion::Rect {
                x: 4.0,
                y: 4.0,
                w: 24.0,
                h: 24.0,
                corner_radius: 0.0,
            }),
            mask: Some(vec![SceneNode::Rect {
                x: 8.0,
                y: 8.0,
                w: 16.0,
                h: 16.0,
                fill: Color::WHITE,
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }]),
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: Vec::new(),
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(255, 0, 0),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    for (x, y) in [(16, 16), (6, 6), (1, 1)] {
        assert_eq!(gpu_image.get_pixel(x, y), cpu_image.get_pixel(x, y));
    }
}

#[test]
fn gpu_four_stop_linear_alpha_mask_matches_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping gradient mask GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(40, 80, 160),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: crate::scene::BlendMode::Multiply,
                clip: None,
                mask: Some(vec![SceneNode::LinearGradient {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 32.0,
                    angle_deg: 45.0,
                    stops: vec![
                        crate::scene::GradientStop {
                            position: 0.0,
                            color: Color::rgba(255, 255, 255, 0),
                        },
                        crate::scene::GradientStop {
                            position: 0.5,
                            color: Color::WHITE,
                        },
                        crate::scene::GradientStop {
                            position: 0.75,
                            color: Color::rgba(255, 255, 255, 128),
                        },
                        crate::scene::GradientStop {
                            position: 1.0,
                            color: Color::rgba(255, 255, 255, 0),
                        },
                    ],
                }]),
                mask_mode: crate::scene::MaskMode::Luminance,
                filters: Vec::new(),
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 32.0,
                    fill: Color::rgb(255, 0, 0),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_pixel = gpu
        .render_frame(&scene, &config)
        .unwrap()
        .get_pixel(24, 16)
        .to_owned();
    let cpu_pixel = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap()
        .get_pixel(24, 16)
        .to_owned();
    for channel in 0..4 {
        assert!(
            (i16::from(gpu_pixel[channel]) - i16::from(cpu_pixel[channel])).abs() <= 3,
            "GPU/CPU gradient mask mismatch: {gpu_pixel:?} vs {cpu_pixel:?}"
        );
    }
}

#[test]
fn gpu_two_stop_radial_alpha_mask_matches_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping radial mask GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: Some(vec![SceneNode::RadialGradient {
                cx: 16.0,
                cy: 16.0,
                r: 12.0,
                stops: vec![
                    crate::scene::GradientStop {
                        position: 0.0,
                        color: Color::WHITE,
                    },
                    crate::scene::GradientStop {
                        position: 1.0,
                        color: Color::rgba(255, 255, 255, 0),
                    },
                ],
            }]),
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: Vec::new(),
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 32.0,
                fill: Color::rgb(255, 0, 0),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(32, 32, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    for (x, y) in [(16, 16), (16, 20), (1, 1)] {
        for channel in 0..4 {
            assert!(
                (i16::from(gpu_image.get_pixel(x, y)[channel])
                    - i16::from(cpu_image.get_pixel(x, y)[channel]))
                .abs()
                    <= 3,
                "GPU/CPU radial mask mismatch at ({x},{y}): {:?} vs {:?}",
                gpu_image.get_pixel(x, y),
                cpu_image.get_pixel(x, y)
            );
        }
    }
}

#[test]
fn gpu_fullscreen_shader_uses_wgpu_shader_runner() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping shader GPU test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Shader {
            x: 0.0,
            y: 0.0,
            w: 32.0,
            h: 16.0,
            source: "return vec4<f32>(uv.x, uv.y, 0.25, 1.0);".into(),
            time: 0.0,
            params: [1.0, 1.0, 1.0, 1.0],
            opacity: 0.5,
        }],
    };
    let image = gpu
        .render_frame(&scene, &FrameConfig::new(32, 16, 0, 30.0))
        .unwrap();
    assert_eq!(gpu.render_stats().gpu_frames, 1);
    assert!(image.get_pixel(1, 1)[2] > 0);
    assert!((120..=136).contains(&image.get_pixel(1, 1)[3]));
    assert_ne!(image.get_pixel(1, 1), image.get_pixel(30, 14));
}

#[test]
fn gpu_shader_layers_preserve_rects_opacity_and_draw_order() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping shader layer test");
        return;
    };
    let scene = Scene {
        nodes: vec![
            SceneNode::Shader {
                x: 2.0,
                y: 1.0,
                w: 8.0,
                h: 6.0,
                source: "return vec4<f32>(1.0, 0.0, 0.0, 1.0);".into(),
                time: 0.0,
                params: [0.0; 4],
                opacity: 1.0,
            },
            SceneNode::Shader {
                x: 5.0,
                y: 3.0,
                w: 4.0,
                h: 2.0,
                source: "return vec4<f32>(0.0, 0.0, 1.0, 1.0);".into(),
                time: 0.0,
                params: [0.0; 4],
                opacity: 0.5,
            },
        ],
    };
    let image = gpu
        .render_frame(&scene, &FrameConfig::new(16, 10, 0, 30.0))
        .unwrap();
    assert_eq!(gpu.render_stats().gpu_frames, 1);
    assert_eq!(image.get_pixel(0, 0)[3], 0);
    assert_eq!(image.get_pixel(3, 2)[0], 255);
    let overlap = image.get_pixel(6, 4);
    assert!(
        overlap[0] > 80 && overlap[2] > 80,
        "overlap was {overlap:?}"
    );
    assert_eq!(image.get_pixel(10, 4)[3], 0);
}

#[test]
fn gpu_shader_region_outside_target_uses_compatibility_path() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping shader bounds test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Shader {
            x: 14.0,
            y: 2.0,
            w: 8.0,
            h: 4.0,
            source: "return vec4<f32>(1.0, 0.0, 0.0, 1.0);".into(),
            time: 0.0,
            params: [0.0; 4],
            opacity: 1.0,
        }],
    };
    let image = gpu
        .render_frame(&scene, &FrameConfig::new(16, 10, 0, 30.0))
        .unwrap();
    assert_eq!(image.width(), 16);
    assert_eq!(image.height(), 10);
    assert!(image.get_pixel(15, 3)[0] > 0);
}

#[test]
fn gpu_shader_suffix_composites_after_regular_gpu_scene() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping mixed shader test");
        return;
    };
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 16.0,
                h: 10.0,
                fill: Color::rgb(255, 0, 0),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Shader {
                x: 4.0,
                y: 2.0,
                w: 6.0,
                h: 4.0,
                source: "return vec4<f32>(0.0, 0.0, 1.0, 1.0);".into(),
                time: 0.0,
                params: [0.0; 4],
                opacity: 0.5,
            },
        ],
    };
    let image = gpu
        .render_frame(&scene, &FrameConfig::new(16, 10, 0, 30.0))
        .unwrap();
    assert_eq!(gpu.render_stats().gpu_frames, 1);
    assert_eq!(image.get_pixel(1, 1)[0], 255);
    let overlap = image.get_pixel(6, 4);
    assert!(
        overlap[0] > 80 && overlap[2] > 80,
        "overlap was {overlap:?}"
    );
}

#[test]
fn gpu_interleaved_shader_preserves_top_level_draw_order() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping interleaved shader test");
        return;
    };
    let rect = |color| SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: 16.0,
        h: 10.0,
        fill: color,
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    let scene = Scene {
        nodes: vec![
            rect(Color::rgb(255, 0, 0)),
            SceneNode::Shader {
                x: 4.0,
                y: 2.0,
                w: 6.0,
                h: 4.0,
                source: "return vec4<f32>(0.0, 0.0, 1.0, 1.0);".into(),
                time: 0.0,
                params: [0.0; 4],
                opacity: 1.0,
            },
            rect(Color::rgb(0, 255, 0)),
        ],
    };
    let image = gpu
        .render_frame(&scene, &FrameConfig::new(16, 10, 0, 30.0))
        .unwrap();
    assert_eq!(image.get_pixel(1, 1)[1], 255);
    assert_eq!(image.get_pixel(6, 4)[1], 255);
    assert_eq!(image.get_pixel(6, 4)[2], 0);
    assert_eq!(gpu.render_stats().gpu_frames, 1);
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn gpu_image_cache_obeys_byte_budget_and_lru_eviction() {
    let Ok(gpu) = WgpuBackend::new().map(|backend| backend.with_image_cache_bytes(4)) else {
        println!("GPU backend unavailable; skipping image cache eviction test");
        return;
    };
    let red = "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%221%22%20height%3D%221%22%3E%3Crect%20width%3D%221%22%20height%3D%221%22%20fill%3D%22%23f00%22%2F%3E%3C%2Fsvg%3E";
    let blue = "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%221%22%20height%3D%221%22%3E%3Crect%20width%3D%221%22%20height%3D%221%22%20fill%3D%22%2300f%22%2F%3E%3C%2Fsvg%3E";
    let scene = Scene {
        nodes: vec![
            SceneNode::Image {
                src: red.into(),
                x: 0.0,
                y: 0.0,
                w: 8.0,
                h: 8.0,
                fit: ImageFit::Fill,
                opacity: 1.0,
            },
            SceneNode::Image {
                src: blue.into(),
                x: 8.0,
                y: 0.0,
                w: 8.0,
                h: 8.0,
                fit: ImageFit::Fill,
                opacity: 1.0,
            },
        ],
    };
    gpu.render_frame(&scene, &FrameConfig::new(16, 8, 0, 30.0))
        .unwrap();
    assert_eq!(gpu.gpu_image_cache_len(), 1);
}

#[test]
fn gpu_image_cache_reconfiguration_trims_existing_textures() {
    let Ok(gpu) = WgpuBackend::new().map(|backend| backend.with_image_cache_bytes(8)) else {
        println!("GPU backend unavailable; skipping image cache reconfiguration test");
        return;
    };
    let red = "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%221%22%20height%3D%221%22%3E%3Crect%20width%3D%221%22%20height%3D%221%22%20fill%3D%22%23f00%22%2F%3E%3C%2Fsvg%3E";
    let blue = "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%221%22%20height%3D%221%22%3E%3Crect%20width%3D%221%22%20height%3D%221%22%20fill%3D%22%2300f%22%2F%3E%3C%2Fsvg%3E";
    for src in [red, blue] {
        let scene = Scene {
            nodes: vec![SceneNode::Image {
                src: src.into(),
                x: 0.0,
                y: 0.0,
                w: 8.0,
                h: 8.0,
                fit: ImageFit::Fill,
                opacity: 1.0,
            }],
        };
        gpu.render_frame(&scene, &FrameConfig::new(8, 8, 0, 30.0))
            .unwrap();
    }
    assert_eq!(gpu.gpu_image_cache_len(), 2);
    let gpu = gpu.with_image_cache_bytes(4);
    assert_eq!(gpu.gpu_image_cache_len(), 1);
}

#[test]
fn gpu_gif_frame_uses_texture_path_and_matches_cpu() {
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, RgbaImage};
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping GIF texture test");
        return;
    };
    let path =
        std::env::temp_dir().join(format!("rust-motion-wgpu-gif-{}.gif", std::process::id()));
    let file = std::fs::File::create(&path).unwrap();
    let mut encoder = GifEncoder::new(file);
    encoder.set_repeat(Repeat::Infinite).unwrap();
    for color in [[255, 0, 0, 255], [0, 0, 255, 255]] {
        let image = RgbaImage::from_pixel(2, 2, image::Rgba(color));
        encoder
            .encode_frame(Frame::from_parts(
                image,
                0,
                0,
                Delay::from_numer_denom_ms(100, 1),
            ))
            .unwrap();
    }
    drop(encoder);
    let scene = Scene {
        nodes: vec![SceneNode::Gif {
            src: path.to_string_lossy().into_owned(),
            time: 0.0,
            x: 0.0,
            y: 0.0,
            w: 16.0,
            h: 16.0,
            playback_rate: 1.0,
            loop_behavior: crate::gif_cache::LoopBehavior::Loop,
            fit: ImageFit::Fill,
            opacity: 1.0,
        }],
    };
    let config = FrameConfig::new(16, 16, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    let mean_error: f64 = gpu_image
        .pixels()
        .zip(cpu_image.pixels())
        .map(|(gpu, cpu)| {
            (0..4)
                .map(|channel| {
                    (i16::from(gpu[channel]) - i16::from(cpu[channel])).unsigned_abs() as u64
                })
                .sum::<u64>()
        })
        .sum::<u64>() as f64
        / (48 * 48 * 4) as f64;
    assert!(mean_error < 18.0, "GPU/CPU GIF mean error was {mean_error}");
    assert!(gpu_image.pixels().any(|pixel| pixel[3] > 0));
    assert_eq!(gpu.render_stats().gpu_frames, 1);
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
    let _ = std::fs::remove_file(path);
}

#[test]
fn gpu_gif_playback_rate_and_loop_behavior_parity_with_cpu() {
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, RgbaImage};
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping GIF playback rate parity test");
        return;
    };
    let path = std::env::temp_dir().join(format!(
        "rust-motion-test-rate-{}.gif",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let file = std::fs::File::create(&path).unwrap();
    let mut encoder = GifEncoder::new(file);
    encoder.set_repeat(Repeat::Infinite).unwrap();
    // Frame 0: Red (0 - 100ms), Frame 1: Blue (100 - 200ms)
    for color in [[255, 0, 0, 255], [0, 0, 255, 255]] {
        let image = RgbaImage::from_pixel(2, 2, image::Rgba(color));
        encoder
            .encode_frame(Frame::from_parts(
                image,
                0,
                0,
                Delay::from_numer_denom_ms(100, 1),
            ))
            .unwrap();
    }
    drop(encoder);

    let cpu = TinySkiaBackend::new();
    let test_cases = [
        // (time_sec, playback_rate, loop_behavior, description)
        (
            0.15,
            0.5,
            crate::gif_cache::LoopBehavior::Loop,
            "0.5x rate should select frame 0 (75ms)",
        ),
        (
            0.06,
            2.0,
            crate::gif_cache::LoopBehavior::Loop,
            "2.0x rate should select frame 1 (120ms)",
        ),
        (
            0.08,
            1.5,
            crate::gif_cache::LoopBehavior::Loop,
            "1.5x rate should select frame 1 (120ms)",
        ),
        (
            0.30,
            1.0,
            crate::gif_cache::LoopBehavior::Loop,
            "Loop past duration wraps to frame 1 (100ms)",
        ),
        (
            0.30,
            1.0,
            crate::gif_cache::LoopBehavior::Pause,
            "Pause past duration clamps to last frame",
        ),
        (
            0.30,
            1.0,
            crate::gif_cache::LoopBehavior::Unmount,
            "Unmount past duration produces nothing",
        ),
    ];

    for (time, playback_rate, loop_behavior, desc) in test_cases {
        let scene = Scene {
            nodes: vec![SceneNode::Gif {
                src: path.to_string_lossy().into_owned(),
                time,
                x: 0.0,
                y: 0.0,
                w: 16.0,
                h: 16.0,
                playback_rate,
                loop_behavior,
                fit: ImageFit::Fill,
                opacity: 1.0,
            }],
        };
        let config = FrameConfig::new(16, 16, 0, 30.0);
        let gpu_image = gpu.render_frame(&scene, &config).unwrap();
        let cpu_image = cpu.render_frame(&scene, &config).unwrap();

        let mean_error: f64 = gpu_image
            .pixels()
            .zip(cpu_image.pixels())
            .map(|(gpu_px, cpu_px)| {
                (0..4)
                    .map(|c| (i16::from(gpu_px[c]) - i16::from(cpu_px[c])).unsigned_abs() as u64)
                    .sum::<u64>()
            })
            .sum::<u64>() as f64
            / (16 * 16 * 4) as f64;

        assert!(
            mean_error < 1.0,
            "GPU/CPU GIF parity mismatch for case '{desc}': mean error {mean_error}"
        );
    }

    let _ = std::fs::remove_file(path);
}

#[test]
fn gpu_gif_frame_index_cache_hit_across_timestamps() {
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, RgbaImage};
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping GIF cache hit test");
        return;
    };
    let path = std::env::temp_dir().join(format!(
        "rust-motion-test-gif-cache-{}.gif",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let file = std::fs::File::create(&path).unwrap();
    let mut encoder = GifEncoder::new(file);
    encoder.set_repeat(Repeat::Infinite).unwrap();
    for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
        let image = RgbaImage::from_pixel(2, 2, image::Rgba(color));
        encoder
            .encode_frame(Frame::from_parts(
                image,
                0,
                0,
                Delay::from_numer_denom_ms(100, 1),
            ))
            .unwrap();
    }
    drop(encoder);

    let make_scene = |time: f64| Scene {
        nodes: vec![SceneNode::Gif {
            src: path.to_string_lossy().into_owned(),
            time,
            x: 0.0,
            y: 0.0,
            w: 16.0,
            h: 16.0,
            playback_rate: 1.0,
            loop_behavior: crate::gif_cache::LoopBehavior::Loop,
            fit: ImageFit::Fill,
            opacity: 1.0,
        }],
    };
    let config = FrameConfig::new(16, 16, 0, 30.0);

    let initial_uploads = gpu.gpu_texture_uploads();
    let initial_hits = gpu.gpu_texture_cache_hits();

    // 1. First render at 10ms -> frame index 0 (upload)
    gpu.render_frame(&make_scene(0.01), &config).unwrap();
    assert_eq!(gpu.gpu_texture_uploads(), initial_uploads + 1);

    // 2. Second render at 50ms -> still frame index 0 (must reuse texture cache, no new upload)
    gpu.render_frame(&make_scene(0.05), &config).unwrap();
    assert_eq!(gpu.gpu_texture_uploads(), initial_uploads + 1);
    assert_eq!(gpu.gpu_texture_cache_hits(), initial_hits + 1);

    // 3. Third render at 90ms -> still frame index 0 (must reuse texture cache)
    gpu.render_frame(&make_scene(0.09), &config).unwrap();
    assert_eq!(gpu.gpu_texture_uploads(), initial_uploads + 1);
    assert_eq!(gpu.gpu_texture_cache_hits(), initial_hits + 2);

    // 4. Render at 130ms -> frame index 1 (second upload)
    gpu.render_frame(&make_scene(0.13), &config).unwrap();
    assert_eq!(gpu.gpu_texture_uploads(), initial_uploads + 2);

    // 5. Render at 210ms -> wraps back to frame index 0 in Loop (must reuse frame 0 texture)
    gpu.render_frame(&make_scene(0.21), &config).unwrap();
    assert_eq!(gpu.gpu_texture_uploads(), initial_uploads + 2);
    assert_eq!(gpu.gpu_texture_cache_hits(), initial_hits + 3);

    let _ = std::fs::remove_file(path);
}

#[test]
fn gpu_emoji_uses_texture_path_and_matches_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping emoji texture test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Emoji {
            emoji: "🔥".into(),
            x: 4.0,
            y: 4.0,
            size: 32.0,
            opacity: 0.75,
        }],
    };
    let config = FrameConfig::new(48, 48, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    let mean_error: f64 = gpu_image
        .pixels()
        .zip(cpu_image.pixels())
        .map(|(gpu, cpu)| {
            (0..4)
                .map(|channel| {
                    (i16::from(gpu[channel]) - i16::from(cpu[channel])).unsigned_abs() as u64
                })
                .sum::<u64>()
        })
        .sum::<u64>() as f64
        / (48 * 48 * 4) as f64;
    assert!(
        mean_error < 18.0,
        "GPU/CPU emoji mean error was {mean_error}"
    );
    assert!(gpu_image.pixels().any(|pixel| pixel[3] > 0));
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn gpu_audio_visualizer_uses_texture_path() {
    let audio = "/System/Library/Sounds/Glass.aiff";
    if !std::path::Path::new(audio).exists() {
        println!("System audio fixture unavailable; skipping audio visualizer test");
        return;
    }
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping audio visualizer test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::AudioVisualizer {
            src: audio.into(),
            x: 0.0,
            y: 0.0,
            width: 64.0,
            height: 32.0,
            color: Color::rgb(0, 220, 255),
            style: crate::scene::VisualizerStyle::default(),
            time: 0.0,
            opacity: 0.8,
        }],
    };
    let config = FrameConfig::new(64, 32, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .unwrap();
    let mean_error: f64 = gpu_image
        .pixels()
        .zip(cpu_image.pixels())
        .map(|(gpu, cpu)| {
            (0..4)
                .map(|channel| {
                    (i16::from(gpu[channel]) - i16::from(cpu[channel])).unsigned_abs() as u64
                })
                .sum::<u64>()
        })
        .sum::<u64>() as f64
        / (64 * 32 * 4) as f64;
    assert!(
        mean_error < 18.0,
        "GPU/CPU audio visualizer mean error was {mean_error}"
    );
    assert!(gpu_image.pixels().any(|pixel| pixel[3] > 0));
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn gpu_renders_transformed_path_stroke_and_three_stop_gradient() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping render comparison");
        return;
    };
    let scene = Scene {
        nodes: vec![
            SceneNode::Group {
                transform: crate::scene::Transform2D {
                    tx: 10.0,
                    ty: 5.0,
                    ..Default::default()
                },
                opacity: 1.0,
                children: vec![SceneNode::Path {
                    d: "M 5 5 L 30 5 L 30 25 L 5 25 Z".into(),
                    fill: Some(Color::rgb(255, 0, 0)),
                    stroke: Some(Color::WHITE),
                    stroke_width: 2.0,
                    opacity: 1.0,
                }],
            },
            SceneNode::LinearGradient {
                x: 0.0,
                y: 36.0,
                w: 96.0,
                h: 24.0,
                angle_deg: 90.0,
                stops: vec![
                    GradientStop {
                        position: 0.0,
                        color: Color::rgb(255, 0, 0),
                    },
                    GradientStop {
                        position: 0.5,
                        color: Color::rgb(0, 255, 0),
                    },
                    GradientStop {
                        position: 1.0,
                        color: Color::rgb(0, 0, 255),
                    },
                ],
            },
            SceneNode::Rect {
                x: 60.0,
                y: 8.0,
                w: 24.0,
                h: 18.0,
                fill: Color::rgb(0, 0, 255),
                stroke: Some(Color::WHITE),
                stroke_width: 4.0,
                corner_radius: 4.0,
            },
        ],
    };
    let config = FrameConfig::new(96, 64, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::headless()
        .render_frame(&scene, &config)
        .unwrap();

    let path_pixel = gpu_image.get_pixel(20, 16);
    assert!(path_pixel[0] > 200 && path_pixel[3] > 200);
    let middle_gradient = gpu_image.get_pixel(48, 48);
    assert!(middle_gradient[1] > middle_gradient[0]);
    assert!(middle_gradient[1] > middle_gradient[2]);
    let rect_stroke = gpu_image.get_pixel(60, 16);
    assert!(rect_stroke[0] > 180 && rect_stroke[1] > 180 && rect_stroke[2] > 180);

    let alpha_error = gpu_image
        .pixels()
        .zip(cpu_image.pixels())
        .map(|(gpu, cpu)| (i16::from(gpu[3]) - i16::from(cpu[3])).unsigned_abs() as u64)
        .sum::<u64>();
    let mean_alpha_error = alpha_error as f64 / (config.width * config.height) as f64;
    assert!(
        mean_alpha_error < 8.0,
        "CPU/GPU mean alpha error was {mean_alpha_error}"
    );
}

#[test]
fn gpu_opacity_layer_preserves_alpha_within_tolerance() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping layer parity test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 0.5,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![crate::scene::SceneFilter::Opacity { amount: 0.5 }],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 8.0,
                y: 8.0,
                w: 32.0,
                h: 24.0,
                fill: Color::rgb(240, 120, 40),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    let config = FrameConfig::new(64, 64, 0, 30.0);
    let gpu_image = gpu.render_frame(&scene, &config).unwrap();
    let cpu_image = TinySkiaBackend::headless()
        .render_frame(&scene, &config)
        .unwrap();
    let alpha_error = gpu_image
        .pixels()
        .zip(cpu_image.pixels())
        .map(|(gpu, cpu)| (i16::from(gpu[3]) - i16::from(cpu[3])).unsigned_abs() as u64)
        .sum::<u64>();
    let mean_alpha_error = alpha_error as f64 / (config.width * config.height) as f64;
    assert!(
        mean_alpha_error < 8.0,
        "CPU/GPU layer mean alpha error was {mean_alpha_error}"
    );
    let rgb_error = gpu_image
        .pixels()
        .zip(cpu_image.pixels())
        .map(|(gpu, cpu)| {
            (0..3)
                .map(|channel| {
                    (i16::from(gpu[channel]) - i16::from(cpu[channel])).unsigned_abs() as u64
                })
                .sum::<u64>()
        })
        .sum::<u64>();
    let mean_rgb_error = rgb_error as f64 / (config.width * config.height * 3) as f64;
    assert!(
        mean_rgb_error < 8.0,
        "CPU/GPU layer mean RGB error was {mean_rgb_error}"
    );
}

#[test]
fn gpu_render_stream_pipelined_matches_render_frame() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping render_stream test");
        return;
    };

    let width = 160;
    let height = 90;
    let total_frames = 5;

    let make_scene = |frame: u32| {
        let offset = frame as f32 * 10.0;
        Scene {
            nodes: vec![
                SceneNode::Rect {
                    x: offset,
                    y: 10.0,
                    w: 40.0,
                    h: 30.0,
                    fill: Color::rgb(200, 50, 80),
                    stroke: Some(Color::WHITE),
                    stroke_width: 2.0,
                    corner_radius: 4.0,
                },
                SceneNode::Circle {
                    cx: 80.0,
                    cy: 45.0 + offset * 0.5,
                    r: 20.0,
                    fill: Color::rgba(50, 150, 250, 180),
                    stroke: None,
                    stroke_width: 0.0,
                },
            ],
        }
    };

    // 1. Render sequentially using render_frame
    let mut sequential_frames = Vec::new();
    for f in 0..total_frames {
        let scene = make_scene(f);
        let cfg = FrameConfig::new(width, height, f, 30.0);
        let img = gpu.render_frame(&scene, &cfg).expect("render_frame failed");
        sequential_frames.push(img.into_raw());
    }

    // 2. Render pipelined stream using render_stream
    let mut streamed_frames = Vec::new();
    gpu.render_stream(
        total_frames,
        &|f| Ok(make_scene(f)),
        &|f| FrameConfig::new(width, height, f, 30.0),
        &mut |_f, rgba: &[u8]| {
            streamed_frames.push(rgba.to_vec());
            Ok(())
        },
    )
    .expect("render_stream failed");

    assert_eq!(streamed_frames.len(), total_frames as usize);
    for f in 0..total_frames as usize {
        assert_eq!(
            streamed_frames[f], sequential_frames[f],
            "Frame {f} rendered via render_stream does not match render_frame"
        );
    }
}

#[test]
fn gpu_native_frame_sink_skips_cpu_readback() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping GPU-native sink test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Rect {
            x: 0.0,
            y: 0.0,
            w: 16.0,
            h: 16.0,
            fill: Color::WHITE,
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        }],
    };
    let mut callback_dimensions = None;
    gpu.render_frame_gpu(
        &scene,
        &FrameConfig::new(16, 16, 0, 30.0),
        |_view, width, height| callback_dimensions = Some((width, height)),
    )
    .unwrap();
    assert_eq!(callback_dimensions, Some((16, 16)));
    let timing = gpu.video_timing_stats();
    assert_eq!(timing.gpu_submit_readback_ns, 0);
    assert!(timing.gpu_submit_no_readback_ns > 0);
}

#[test]
fn gpu_native_stream_delivers_ordered_frames_without_readback() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping GPU-native stream test");
        return;
    };
    let mut delivered = Vec::new();
    gpu.render_stream_gpu(
        3,
        &|frame| {
            Ok(Scene {
                nodes: vec![SceneNode::Rect {
                    x: frame as f32,
                    y: 0.0,
                    w: 8.0,
                    h: 8.0,
                    fill: Color::WHITE,
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            })
        },
        &|frame| FrameConfig::new(16, 16, frame, 30.0),
        |frame, _view, width, height| delivered.push((frame, width, height)),
    )
    .unwrap();
    assert_eq!(delivered, vec![(0, 16, 16), (1, 16, 16), (2, 16, 16)]);
    let timing = gpu.video_timing_stats();
    assert_eq!(timing.gpu_submit_readback_ns, 0);
    assert!(timing.gpu_submit_no_readback_ns > 0);
}

#[test]
fn image_fit_geometry_matches_expected_crop_and_letterbox() {
    let contain =
        image_placement(ImageFit::Contain, 200.0, 100.0, 10.0, 20.0, 100.0, 100.0).unwrap();
    assert_eq!(contain.destination, [10.0, 45.0, 100.0, 50.0]);
    assert_eq!(contain.source_uv, [0.0, 0.0, 1.0, 1.0]);

    let cover = image_placement(ImageFit::Cover, 200.0, 100.0, 0.0, 0.0, 100.0, 100.0).unwrap();
    assert_eq!(cover.destination, [0.0, 0.0, 100.0, 100.0]);
    assert_eq!(cover.source_uv, [0.25, 0.0, 0.75, 1.0]);

    let fill = image_placement(ImageFit::Fill, 200.0, 100.0, 1.0, 2.0, 30.0, 40.0).unwrap();
    assert_eq!(fill.destination, [1.0, 2.0, 30.0, 40.0]);
    assert_eq!(fill.source_uv, [0.0, 0.0, 1.0, 1.0]);
}

#[test]
fn image_fit_none_and_scale_down_never_upscale() {
    let none = image_placement(ImageFit::None, 200.0, 100.0, 0.0, 0.0, 80.0, 80.0).unwrap();
    assert_eq!(none.destination, [0.0, 0.0, 80.0, 80.0]);
    for (actual, expected) in none.source_uv.into_iter().zip([0.3, 0.1, 0.7, 0.9]) {
        assert!((actual - expected).abs() < 1e-6);
    }

    let scale_down =
        image_placement(ImageFit::ScaleDown, 20.0, 10.0, 0.0, 0.0, 100.0, 100.0).unwrap();
    assert_eq!(scale_down.destination, [40.0, 45.0, 20.0, 10.0]);
}

#[test]
fn unsupported_nodes_trigger_cpu_fallback() {
    let mut scene = Scene::new();
    scene.push(SceneNode::Shader {
        x: 0.0,
        y: 0.0,
        w: 10.0,
        h: 10.0,
        source: "return vec4<f32>(1.0);".into(),
        time: 0.0,
        params: [0.0; 4],
        opacity: 1.0,
    });
    scene.push(SceneNode::Text {
        x: 0.0,
        y: 20.0,
        content: "text".into(),
        font_size: 20.0,
        color: Color::WHITE,
        font_weight: 400,
        font_sources: Vec::new(),
    });
    assert!(gpu_supports_scene(&scene));

    let image_scene = Scene {
        nodes: vec![SceneNode::Image {
            src: "asset.png".into(),
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            fit: crate::scene::ImageFit::Cover,
            opacity: 1.0,
        }],
    };
    assert!(gpu_supports_scene(&image_scene));

    let invalid_path_scene = Scene {
        nodes: vec![SceneNode::Path {
            d: "M 0 0 L nope".into(),
            fill: Some(Color::WHITE),
            stroke: None,
            stroke_width: 0.0,
            opacity: 1.0,
        }],
    };
    // The CPU draws what parses before the first error, here nothing.
    let commands = compile_scene(&invalid_path_scene, &TinySkiaBackend::headless()).unwrap();
    assert!(commands.is_empty());
}

#[test]
fn path_strokes_groups_and_multistop_gradients_compile_for_gpu() {
    let scene = Scene {
        nodes: vec![SceneNode::Group {
            transform: crate::scene::Transform2D {
                tx: 12.0,
                ty: 8.0,
                scale_x: 1.5,
                scale_y: 0.75,
                rotate_deg: 15.0,
            },
            opacity: 0.6,
            children: vec![
                SceneNode::Path {
                    d: "M 0 0 C 20 0 20 20 40 20 L 40 40 Z".into(),
                    fill: Some(Color::rgb(255, 0, 0)),
                    stroke: Some(Color::WHITE),
                    stroke_width: 3.0,
                    opacity: 0.8,
                },
                SceneNode::Rect {
                    x: 45.0,
                    y: 0.0,
                    w: 20.0,
                    h: 20.0,
                    fill: Color::BLACK,
                    stroke: Some(Color::WHITE),
                    stroke_width: 2.0,
                    corner_radius: 4.0,
                },
                SceneNode::Circle {
                    cx: 75.0,
                    cy: 10.0,
                    r: 8.0,
                    fill: Color::BLACK,
                    stroke: Some(Color::WHITE),
                    stroke_width: 2.0,
                },
                SceneNode::LinearGradient {
                    x: 0.0,
                    y: 45.0,
                    w: 80.0,
                    h: 20.0,
                    angle_deg: 90.0,
                    stops: vec![
                        GradientStop {
                            position: 0.0,
                            color: Color::rgb(255, 0, 0),
                        },
                        GradientStop {
                            position: 0.5,
                            color: Color::rgb(0, 255, 0),
                        },
                        GradientStop {
                            position: 1.0,
                            color: Color::rgb(0, 0, 255),
                        },
                    ],
                },
            ],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    let commands = compile_scene(&scene, &TinySkiaBackend::headless()).unwrap();
    assert_eq!(
        commands.len(),
        5,
        "path fill/stroke, rect, circle, gradient"
    );
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, DrawCommand::Mesh { .. }))
            .count(),
        2
    );
    let gradient = commands.last().unwrap().instance();
    assert_eq!(gradient.kind_data[1], 3);
    assert!((gradient.params[3] - 0.6).abs() < f32::EPSILON);

    let expected = crate::scene::Transform2D {
        tx: 12.0,
        ty: 8.0,
        scale_x: 1.5,
        scale_y: 0.75,
        rotate_deg: 15.0,
    }
    .to_tiny_skia();
    assert_eq!(gradient.transform_x, transform_rows(expected).0);
    assert_eq!(gradient.transform_y, transform_rows(expected).1);
}

#[test]
fn nested_groups_compile_with_the_inner_transform_first() {
    use crate::scene::Transform2D;
    let group = |transform, child| SceneNode::Group {
        transform,
        opacity: 1.0,
        children: vec![child],
    };
    let rect = SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: 20.0,
        h: 20.0,
        fill: Color::WHITE,
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    let scene = Scene {
        nodes: vec![group(
            Transform2D::translate(20.0, 20.0).with_scale_uniform(2.0),
            group(Transform2D::translate(10.0, 0.0), rect),
        )],
    };
    let commands = compile_scene(&scene, &TinySkiaBackend::headless()).unwrap();
    // 2 * (local + (10, 0)) + (20, 20)
    let expected = tiny_skia::Transform::from_row(2.0, 0.0, 0.0, 2.0, 40.0, 20.0);
    let instance = commands[0].instance();
    assert_eq!(instance.transform_x, transform_rows(expected).0);
    assert_eq!(instance.transform_y, transform_rows(expected).1);
}

#[test]
fn gradients_beyond_the_uniform_limit_are_drawn_in_runs() {
    let scene = Scene {
        nodes: vec![SceneNode::LinearGradient {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
            angle_deg: 0.0,
            stops: (0..=MAX_GRADIENT_STOPS)
                .map(|index| GradientStop {
                    position: index as f32 / MAX_GRADIENT_STOPS as f32,
                    color: Color::WHITE,
                })
                .collect(),
        }],
    };

    let commands = compile_scene(&scene, &TinySkiaBackend::headless()).unwrap();
    assert_eq!(commands.len(), 2);
}

#[test]
fn plain_normal_layers_compile_as_gpu_opacity_groups() {
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 0.5,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![crate::scene::SceneFilter::Opacity { amount: 0.5 }],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
                fill: Color::WHITE,
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(gpu_supports_scene(&scene));
    assert!(
        (compile_scene(&scene, &TinySkiaBackend::headless()).unwrap()[0]
            .instance()
            .params[3]
            - 0.25)
            .abs()
            < f32::EPSILON
    );
}

#[test]
fn disjoint_texture_layers_compile_as_gpu_opacity_groups() {
    let source = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let layer = |second_x| SceneNode::Layer {
        opacity: 0.5,
        blend_mode: crate::scene::BlendMode::Normal,
        clip: None,
        mask: None,
        mask_mode: crate::scene::MaskMode::Alpha,
        filters: Vec::new(),
        shadow: None,
        children: vec![
            SceneNode::Image {
                src: source.into(),
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
                fit: ImageFit::Fill,
                opacity: 1.0,
            },
            SceneNode::Image {
                src: source.into(),
                x: second_x,
                y: 0.0,
                w: 10.0,
                h: 10.0,
                fit: ImageFit::Fill,
                opacity: 1.0,
            },
        ],
    };
    assert!(gpu_supports_scene(&Scene {
        nodes: vec![layer(12.0)],
    }));
    assert!(!gpu_supports_scene(&Scene {
        nodes: vec![layer(8.0)],
    }));
    let transformed = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 0.5,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: Vec::new(),
            shadow: None,
            children: vec![
                SceneNode::Group {
                    transform: crate::scene::Transform2D::translate(0.0, 0.0),
                    opacity: 1.0,
                    children: vec![SceneNode::Image {
                        src: source.into(),
                        x: 0.0,
                        y: 0.0,
                        w: 10.0,
                        h: 10.0,
                        fit: ImageFit::Fill,
                        opacity: 1.0,
                    }],
                },
                SceneNode::Group {
                    transform: crate::scene::Transform2D::translate(12.0, 0.0).with_rotate(5.0),
                    opacity: 1.0,
                    children: vec![SceneNode::Image {
                        src: source.into(),
                        x: 0.0,
                        y: 0.0,
                        w: 10.0,
                        h: 10.0,
                        fit: ImageFit::Fill,
                        opacity: 1.0,
                    }],
                },
            ],
        }],
    };
    assert!(gpu_supports_scene(&transformed));
}

#[test]
fn overlapping_texture_layer_reports_offscreen_fallback_reason() {
    let scene = Scene {
            nodes: vec![SceneNode::Layer {
                opacity: 0.5,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: Vec::new(),
                shadow: None,
                children: vec![
                    SceneNode::Image {
                        src: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=".into(),
                        x: 0.0,
                        y: 0.0,
                        w: 10.0,
                        h: 10.0,
                        fit: ImageFit::Fill,
                        opacity: 1.0,
                    },
                    SceneNode::Image {
                        src: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=".into(),
                        x: 8.0,
                        y: 0.0,
                        w: 10.0,
                        h: 10.0,
                        fit: ImageFit::Fill,
                        opacity: 1.0,
                    },
                ],
            }],
        };
    assert_eq!(
        gpu_fallback_reason(&scene),
        "overlapping texture layer requires offscreen compositing"
    );
    let mut filtered = scene.clone();
    if let Some(SceneNode::Layer { filters, .. }) = filtered.nodes.first_mut() {
        filters.push(crate::scene::SceneFilter::Blur { sigma: 2.0 });
    }
    assert!(trailing_overlap_texture_layer(&filtered).is_none());

    let mut opacity_chain = scene.clone();
    if let Some(SceneNode::Layer { filters, .. }) = opacity_chain.nodes.first_mut() {
        filters.extend([
            crate::scene::SceneFilter::Opacity { amount: 0.8 },
            crate::scene::SceneFilter::Opacity { amount: 0.5 },
        ]);
    }
    let (_, _, effective_opacity) = trailing_overlap_texture_layer(&opacity_chain)
        .expect("opacity-only overlap layer should use GPU compositing");
    assert!((effective_opacity - 0.2).abs() < f32::EPSILON);
}

#[test]
fn invalid_opacity_filter_does_not_enter_gpu_path() {
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![crate::scene::SceneFilter::Opacity { amount: 1.1 }],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
                fill: Color::WHITE,
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        }],
    };
    assert!(!gpu_supports_scene(&scene));
}

#[test]
fn gpu_e2e_profiling_stream_and_summary() {
    let Ok(backend) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping profiling test");
        return;
    };

    let backend = backend.with_profiling(true);
    assert!(backend.is_profiling_enabled());

    let width = 160;
    let height = 120;
    let total_frames = 5;

    let scene_fn = |frame: u32| -> Result<Scene, RasterError> {
        let mut scene = Scene::new();
        scene.push(SceneNode::Rect {
            x: 0.0,
            y: 0.0,
            w: width as f32,
            h: height as f32,
            fill: Color::rgb(20, 30, 40),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        });
        scene.push(SceneNode::Rect {
            x: (frame * 15) as f32,
            y: 30.0,
            w: 40.0,
            h: 40.0,
            fill: Color::rgba(255, 100, 50, 200),
            stroke: Some(Color::WHITE),
            stroke_width: 2.0,
            corner_radius: 4.0,
        });
        Ok(scene)
    };

    let config_fn = |frame: u32| -> FrameConfig { FrameConfig::new(width, height, frame, 30.0) };

    let mut consumed_frames = 0;
    let mut sink = |_frame: u32, pixels: &[u8]| -> Result<(), RasterError> {
        assert_eq!(pixels.len(), (width * height * 4) as usize);
        consumed_frames += 1;
        Ok(())
    };

    backend
        .render_stream(total_frames, &scene_fn, &config_fn, &mut sink)
        .expect("render_stream failed");

    assert_eq!(consumed_frames, total_frames);

    let samples = backend.profile_samples();
    assert_eq!(samples.len() as u32, total_frames);

    for (i, sample) in samples.iter().enumerate() {
        assert_eq!(sample.frame_idx, i as u32);
        assert!(!sample.cpu_fallback);
        assert_eq!(sample.readback_bytes, (width * height * 4) as u64);
        assert!(sample.total_frame_ns > 0);
    }

    let summary = backend.profile_summary();
    assert_eq!(summary.total_frames, total_frames);
    assert_eq!(summary.gpu_frames, total_frames);
    assert_eq!(summary.cpu_fallback_frames, 0);
    assert!(summary.session_wall_ms > 0.0);
    assert!(summary.throughput_fps > 0.0);
    assert!(summary.total_frame.mean_ms > 0.0);

    assert!(summary.scene_eval.mean_ms >= 0.0);
    assert!(summary.compile_encode.mean_ms >= 0.0);
    assert!(summary.submission_wait.mean_ms >= 0.0);
    assert!(summary.readback.mean_ms > 0.0);
    assert_eq!(
        summary.readback.bytes_per_frame,
        (width * height * 4) as f64
    );
    assert_eq!(
        summary.readback.total_bytes,
        (width * height * 4 * total_frames) as u64
    );

    assert!(summary.total_frame.p50_ms <= summary.total_frame.p95_ms);
    assert!(summary.total_frame.p95_ms <= summary.total_frame.p99_ms);
    assert!(summary.total_frame.min_ms <= summary.total_frame.max_ms);

    let table = summary.render_table();
    assert!(table.contains("Pipeline Stage"));
    assert!(table.contains("p50"));
    assert!(table.contains("Compile & Command Encode"));
    assert!(table.contains("GPU Fence Wait (CPU)"));
    assert!(table.contains("Readback"));
    assert!(table.contains("Total Frame Latency"));
    assert!(table.contains("Image Cache:"));
    assert!(table.contains("Text Atlas:"));
    assert!(table.contains("Throughput:"));

    backend.reset_profiling();
    assert_eq!(backend.profile_samples().len(), 0);
}

#[test]
fn gpu_e2e_profiling_single_frame() {
    let Ok(backend) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping profiling test");
        return;
    };

    let backend = backend.with_profiling(true);
    let mut scene = Scene::new();
    scene.push(SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: 64.0,
        h: 64.0,
        fill: Color::rgb(255, 0, 0),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    });

    let config = FrameConfig::new(64, 64, 7, 30.0);
    let img = backend
        .render_frame(&scene, &config)
        .expect("render_frame failed");
    assert_eq!(img.width(), 64);
    assert_eq!(img.height(), 64);

    let samples = backend.profile_samples();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].frame_idx, 7);
    assert_eq!(samples[0].readback_bytes, 64 * 64 * 4);
    assert!(!samples[0].cpu_fallback);

    let summary = backend.profile_summary();
    assert_eq!(summary.total_frames, 1);
    assert_eq!(summary.gpu_frames, 1);
}

#[test]
fn gpu_e2e_profiling_disabled_zero_samples() {
    let Ok(backend) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping profiling test");
        return;
    };

    assert!(!backend.is_profiling_enabled());
    let scene = Scene::new();
    let config = FrameConfig::new(64, 64, 0, 30.0);
    let _ = backend.render_frame(&scene, &config);

    assert_eq!(backend.profile_samples().len(), 0);
    assert_eq!(backend.profile_summary().total_frames, 0);
}

#[test]
fn render_ir_representative_scene_matches_cpu_and_wgpu_executors() {
    use crate::render_ir::{
        lower_scene_to_plan, CpuReferenceExecutor, LowerOptions, RenderExecutor,
    };

    let Ok(wgpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping Render IR differential test");
        return;
    };
    let cpu_backend = TinySkiaBackend::new();
    let cpu_exec = CpuReferenceExecutor::new(&cpu_backend);
    let tiny_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 160.0,
                h: 120.0,
                fill: Color::rgb(16, 24, 40),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Rect {
                x: 12.0,
                y: 12.0,
                w: 64.0,
                h: 40.0,
                fill: Color::rgb(235, 110, 45),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Path {
                d: "M 96 16 L 144 16 L 144 64 L 96 64 Z".into(),
                fill: Some(Color::rgb(50, 200, 140)),
                stroke: None,
                stroke_width: 0.0,
                opacity: 1.0,
            },
            SceneNode::Image {
                src: tiny_png.into(),
                x: 16.0,
                y: 72.0,
                w: 32.0,
                h: 32.0,
                fit: ImageFit::Fill,
                opacity: 1.0,
            },
            SceneNode::Text {
                x: 60.0,
                y: 96.0,
                content: "IR".into(),
                font_size: 20.0,
                color: Color::WHITE,
                font_weight: 400,
                font_sources: Vec::new(),
            },
        ],
    };
    let config = FrameConfig::new(160, 120, 0, 30.0);
    let caps = RenderExecutor::capabilities(&wgpu);
    let opts = LowerOptions {
        max_texture_dimension_2d: caps.max_texture_dimension_2d,
        capabilities: caps.flags,
        msaa_samples: SAMPLE_COUNT,
    };

    let plan_a = lower_scene_to_plan(&scene, &config, &opts).expect("lowering succeeds");
    let plan_b = lower_scene_to_plan(&scene, &config, &opts).expect("lowering succeeds");
    assert_eq!(plan_a.pass_order, plan_b.pass_order);
    assert_eq!(plan_a.dump_text(), plan_b.dump_text());
    assert!(plan_a.dump_json().is_ok());

    let (cpu_img, cpu_report) = cpu_exec.execute_plan(&plan_a, &config).expect("CPU plan");
    let (gpu_img, gpu_report) = wgpu.execute_plan(&plan_a, &config).expect("WGPU plan");
    assert_eq!(cpu_report.cpu_island_passes, 0);
    assert_eq!(gpu_report.cpu_island_passes, 0);
    assert_eq!(gpu_report.passes_executed, plan_a.pass_order.len());

    // Exact match on interior solid rect, path rect, and background pixels.
    assert_eq!(gpu_img.get_pixel(4, 4), cpu_img.get_pixel(4, 4));
    assert_eq!(gpu_img.get_pixel(40, 30), cpu_img.get_pixel(40, 30));
    assert_eq!(gpu_img.get_pixel(120, 40), cpu_img.get_pixel(120, 40));

    let max_channel_diff = cpu_img
        .as_raw()
        .iter()
        .zip(gpu_img.as_raw().iter())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(
        max_channel_diff <= 24,
        "unexpected CPU/WGPU channel diff: {max_channel_diff}"
    );
}

#[test]
fn render_ir_offscreen_overlap_plan_executes_multi_pass_on_wgpu() {
    use crate::render_ir::{CpuReferenceExecutor, RenderExecutor};

    let Ok(wgpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping multi-pass Render IR test");
        return;
    };
    let cpu_backend = TinySkiaBackend::headless();
    let cpu_exec = CpuReferenceExecutor::new(&cpu_backend);
    let tiny_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 64.0,
                h: 64.0,
                fill: Color::rgb(20, 30, 50),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 0.5,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: Vec::new(),
                shadow: None,
                children: vec![
                    SceneNode::Image {
                        src: tiny_png.into(),
                        x: 8.0,
                        y: 8.0,
                        w: 32.0,
                        h: 32.0,
                        fit: ImageFit::Fill,
                        opacity: 1.0,
                    },
                    SceneNode::Image {
                        src: tiny_png.into(),
                        x: 20.0,
                        y: 20.0,
                        w: 32.0,
                        h: 32.0,
                        fit: ImageFit::Fill,
                        opacity: 1.0,
                    },
                ],
            },
        ],
    };
    let config = FrameConfig::new(64, 64, 0, 30.0);
    let plan = wgpu
        .compile_render_plan(&scene, &config)
        .expect("overlap plan compiles");
    assert_eq!(plan.pass_order.len(), 3);
    assert_eq!(plan.transient_pool_slots, 1);
    assert!(plan.peak_transient_bytes > 0);

    let (cpu_img, _) = cpu_exec.execute_plan(&plan, &config).unwrap();
    let (gpu_img, gpu_report) = wgpu.execute_plan(&plan, &config).unwrap();
    assert_eq!(gpu_report.passes_executed, 3);
    assert_eq!(gpu_report.cpu_island_passes, 0);

    let max_diff = cpu_img
        .as_raw()
        .iter()
        .zip(gpu_img.as_raw().iter())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(max_diff <= 2, "overlap diff too high: {max_diff}");
}

#[test]
fn render_ir_unsupported_compute_pass_returns_explicit_error_on_wgpu() {
    use crate::render_ir::{
        CapabilityFlags, ColorMetadata, ExecutionError, ExecutionPlan, PassId, PassNode, PassOp,
        PixelFormat, RenderExecutor, RenderGraph, ResourceDesc, ResourceId, ResourceLifetime,
        TextureUsage,
    };

    let Ok(wgpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping unsupported compute error test");
        return;
    };
    let mut graph = RenderGraph::new(32, 32);
    graph.add_resource(ResourceDesc {
        id: ResourceId(0),
        label: "out".into(),
        width: 32,
        height: 32,
        format: PixelFormat::Rgba8Unorm,
        color: ColorMetadata::srgb_premultiplied(),
        sample_count: 1,
        usage: TextureUsage::STORAGE.union(TextureUsage::COPY_SRC),
        lifetime: ResourceLifetime::Output,
    });
    graph.set_output(ResourceId(0));
    graph.add_pass(PassNode {
        id: PassId(0),
        label: "unknown_compute".into(),
        op: PassOp::Compute {
            kernel: "unknown_compute_kernel".into(),
            workgroups: [2, 2, 1],
            params: vec![1.5],
        },
        reads: Vec::new(),
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::COMPUTE_PASS,
    });
    let plan = ExecutionPlan::compile(graph).unwrap();
    let err = wgpu
        .execute_plan(&plan, &FrameConfig::new(32, 32, 0, 30.0))
        .unwrap_err();
    assert!(matches!(
        err,
        ExecutionError::UnsupportedCapability {
            backend: "wgpu",
            pass: PassId(0),
            ..
        }
    ));
}

#[test]
fn render_ir_cpu_island_pass_reports_fallback_telemetry() {
    use crate::render_ir::{
        CapabilityFlags, ColorMetadata, ExecutionPlan, PassId, PassNode, PassOp, PixelFormat,
        RenderExecutor, RenderGraph, ResourceDesc, ResourceId, ResourceLifetime, TextureUsage,
    };

    let Ok(wgpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping CpuIsland telemetry test");
        return;
    };
    let mut graph = RenderGraph::new(64, 64);
    graph.add_resource(ResourceDesc {
        id: ResourceId(0),
        label: "out".into(),
        width: 64,
        height: 64,
        format: PixelFormat::Rgba8Unorm,
        color: ColorMetadata::srgb_premultiplied(),
        sample_count: 1,
        usage: TextureUsage::RENDER_TARGET.union(TextureUsage::CPU_READBACK),
        lifetime: ResourceLifetime::Output,
    });
    graph.set_output(ResourceId(0));
    graph.add_pass(PassNode {
        id: PassId(0),
        label: "explicit_cpu_island".into(),
        op: PassOp::CpuIsland {
            scene: Scene {
                nodes: vec![SceneNode::Rect {
                    x: 8.0,
                    y: 8.0,
                    w: 48.0,
                    h: 48.0,
                    fill: Color::rgb(90, 180, 240),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
            bounds: None,
            reason: "explicit test island".into(),
        },
        reads: Vec::new(),
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::CPU_ISLAND,
    });
    let plan = ExecutionPlan::compile(graph).unwrap();
    let (img, report) = wgpu
        .execute_plan(&plan, &FrameConfig::new(64, 64, 0, 30.0))
        .unwrap();
    assert_eq!(report.cpu_island_passes, 1);
    assert_eq!(report.fallback_reasons, vec!["explicit test island"]);
    assert_eq!(img.get_pixel(20, 20).0, [90, 180, 240, 255]);
}

#[test]
fn gpu_compute_blur_layer_matches_cpu_reference_on_apple_silicon() {
    let Ok(wgpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping GPU compute blur test");
        return;
    };
    let cpu = TinySkiaBackend::headless();
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 96.0,
                h: 96.0,
                fill: Color::rgb(14, 20, 34),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 0.8,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![crate::scene::SceneFilter::Blur { sigma: 2.0 }],
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 24.0,
                    y: 24.0,
                    w: 48.0,
                    h: 48.0,
                    fill: Color::rgb(235, 95, 45),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };
    let config = FrameConfig::new(96, 96, 0, 30.0);
    let cpu_img = cpu.render_frame(&scene, &config).unwrap();
    let gpu_img = wgpu.render_frame(&scene, &config).unwrap();

    assert!(wgpu.compute_pass_count() >= 2);
    assert_eq!(wgpu.render_stats().gpu_frames, 1);
    assert_eq!(wgpu.render_stats().cpu_fallback_frames, 0);

    let max_diff = cpu_img
        .as_raw()
        .iter()
        .zip(gpu_img.as_raw().iter())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(max_diff <= 2, "GPU compute blur diff too high: {max_diff}");
}

#[test]
fn gpu_compute_color_matrix_matches_cpu_reference() {
    use crate::render_ir::{
        CapabilityFlags, ClearOp, ColorMetadata, CpuReferenceExecutor, ExecutionPlan, PassId,
        PassNode, PassOp, PixelFormat, RenderExecutor, RenderGraph, ResourceDesc, ResourceId,
        ResourceLifetime, TextureUsage, KERNEL_COLOR_MATRIX,
    };

    let Ok(wgpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping GPU compute color matrix test");
        return;
    };
    let cpu_backend = TinySkiaBackend::headless();
    let cpu_exec = CpuReferenceExecutor::new(&cpu_backend);

    let mut graph = RenderGraph::new(32, 32);
    let make_desc = |id: u32, label: &str, lifetime: ResourceLifetime| ResourceDesc {
        id: ResourceId(id),
        label: label.into(),
        width: 32,
        height: 32,
        format: PixelFormat::Rgba8Unorm,
        color: ColorMetadata::srgb_premultiplied(),
        sample_count: 1,
        usage: TextureUsage::RENDER_TARGET
            .union(TextureUsage::STORAGE)
            .union(TextureUsage::SAMPLED)
            .union(TextureUsage::COPY_SRC),
        lifetime,
    };
    graph.add_resource(make_desc(0, "out", ResourceLifetime::Output));
    graph.add_resource(make_desc(1, "src", ResourceLifetime::Transient));
    graph.set_output(ResourceId(0));

    graph.add_pass(PassNode {
        id: PassId(0),
        label: "fill".into(),
        op: PassOp::Raster2D {
            scene: Scene {
                nodes: vec![SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 32.0,
                    fill: Color::rgb(120, 80, 200),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
            clear: ClearOp::Clear(Color::TRANSPARENT),
            path_mask: None,
        },
        reads: Vec::new(),
        writes: vec![ResourceId(1)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
    });
    graph.add_pass(PassNode {
        id: PassId(1),
        label: "cm".into(),
        op: PassOp::Compute {
            kernel: KERNEL_COLOR_MATRIX.into(),
            workgroups: [4, 4, 1],
            params: vec![0.5, 0.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.0, 0.0, 0.0, 0.5, 0.0],
        },
        reads: vec![ResourceId(1)],
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::COMPUTE_PASS,
    });

    let plan = ExecutionPlan::compile(graph).unwrap();
    let cfg = FrameConfig::new(32, 32, 0, 30.0);
    let (cpu_img, _) = cpu_exec.execute_plan(&plan, &cfg).unwrap();
    let (gpu_img, gpu_report) = wgpu.execute_plan(&plan, &cfg).unwrap();
    assert_eq!(gpu_report.compute_passes, 1);
    assert_eq!(gpu_img.as_raw(), cpu_img.as_raw());
}

#[test]
fn gpu_mixed_scene_uses_bounded_cpu_island_with_area_telemetry() {
    let Ok(wgpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping bounded CPU island GPU test");
        return;
    };
    let cpu = TinySkiaBackend::headless();
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 4200.0,
                h: 64.0,
                fill: Color::rgb(15, 22, 38),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            cpu_only_layer(32.0, 16.0, 32.0, Color::rgb(65, 195, 240)),
            SceneNode::Rect {
                x: 3000.0,
                y: 8.0,
                w: 72.0,
                h: 48.0,
                fill: Color::rgb(60, 200, 140),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
        ],
    };
    let cfg = FrameConfig::new(4200, 64, 0, 30.0);
    let cpu_img = cpu.render_frame(&scene, &cfg).unwrap();
    let gpu_img = wgpu.render_frame(&scene, &cfg).unwrap();

    assert_eq!(wgpu.render_stats().gpu_frames, 1);
    assert_eq!(wgpu.render_stats().cpu_fallback_frames, 0);
    assert_eq!(wgpu.cpu_island_frames(), 1);
    // The layer ends at x = 64 and its blur reaches 2001 px further, over the
    // whole height of the canvas.
    assert_eq!(wgpu.cpu_island_pixels(), 2065 * 64);
    assert_eq!(wgpu.cpu_island_upload_bytes(), 2065 * 64 * 4);

    let max_diff = cpu_img
        .as_raw()
        .iter()
        .zip(gpu_img.as_raw().iter())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(
        max_diff <= 2,
        "bounded CPU island + GPU composite diff too high: {max_diff}"
    );
}

#[test]
fn gpu_render_stream_executes_blur_layer_without_full_frame_fallback() {
    let Ok(wgpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping streaming blur layer test");
        return;
    };
    let cpu = TinySkiaBackend::headless();
    let make_scene = |frame: u32| Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 64.0,
                h: 64.0,
                fill: Color::rgb(12, 16, 24),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![crate::scene::SceneFilter::Blur { sigma: 1.5 }],
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 16.0 + frame as f32 * 2.0,
                    y: 16.0,
                    w: 24.0,
                    h: 24.0,
                    fill: Color::rgb(200, 80, 120),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };

    let mut stream_frames: Vec<Vec<u8>> = Vec::new();
    wgpu.render_stream(
        3,
        &|f| Ok(make_scene(f)),
        &|f| FrameConfig::new(64, 64, f, 30.0),
        &mut |_f, rgba: &[u8]| {
            stream_frames.push(rgba.to_vec());
            Ok(())
        },
    )
    .unwrap();

    assert_eq!(wgpu.render_stats().cpu_fallback_frames, 0);
    assert!(wgpu.compute_pass_count() >= 6);
    for (f, gpu_bytes) in stream_frames.iter().enumerate() {
        let cpu_img = cpu
            .render_frame(
                &make_scene(f as u32),
                &FrameConfig::new(64, 64, f as u32, 30.0),
            )
            .unwrap();
        let max_diff = cpu_img
            .as_raw()
            .iter()
            .zip(gpu_bytes.iter())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        assert!(max_diff <= 2, "stream blur frame {f} diff: {max_diff}");
    }
}

fn many_unique_text_scene(frame: u32) -> Scene {
    Scene {
        nodes: (0..80u32)
            .map(|index| SceneNode::Text {
                x: 40.0 + (index % 8) as f32 * 230.0,
                y: 70.0 + (index / 8) as f32 * 92.0,
                content: format!("Atlas text {frame:04} {index:02} Remotion parity"),
                font_size: 28.0,
                color: Color::WHITE,
                font_weight: 400,
                font_sources: Vec::new(),
            })
            .collect(),
    }
}

/// Text that changes every frame (captions, counters) must not push a long
/// render onto the CPU once the 2048x2048 glyph atlas has filled up. This
/// needs no GPU adapter: it only exercises scene compilation.
#[test]
fn text_atlas_exhaustion_does_not_cause_permanent_cpu_fallback() {
    let font = TinySkiaBackend::new();
    // Enough unique strings to fill the atlas several times over.
    for frame in 0..120 {
        let scene = many_unique_text_scene(frame);
        assert!(
            compile_scene_with_path_mask(&scene, &font, (64, 64)).is_some(),
            "frame {frame} fell back to the CPU after the text atlas filled up"
        );
    }
}

#[test]
fn gpu_keeps_rendering_text_after_atlas_exhaustion() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping atlas exhaustion test");
        return;
    };
    let config = |frame| FrameConfig::new(1920, 1080, frame, 30.0);
    for frame in 0..60 {
        gpu.render_frame(&many_unique_text_scene(frame), &config(frame))
            .unwrap();
    }
    let stats = gpu.render_stats();
    assert_eq!(
        stats.cpu_fallback_frames,
        0,
        "{:?}",
        gpu.last_cpu_fallback_reason()
    );
    assert_eq!(stats.gpu_frames, 60);
}

#[test]
fn gpu_translucent_darken_and_lighten_layers_match_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping darken/lighten GPU test");
        return;
    };
    let rect = |x: f32, color: Color| SceneNode::Rect {
        x,
        y: 8.0,
        w: 24.0,
        h: 16.0,
        fill: color,
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    let layer = |mode, x: f32, color: Color| SceneNode::Layer {
        opacity: 0.7,
        blend_mode: mode,
        clip: None,
        mask: None,
        mask_mode: crate::scene::MaskMode::Alpha,
        filters: Vec::new(),
        shadow: None,
        children: vec![rect(x, color)],
    };
    let base = SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: 48.0,
        h: 32.0,
        fill: Color::rgba(40, 160, 220, 200),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    let darken = crate::scene::BlendMode::Darken;
    let lighten = crate::scene::BlendMode::Lighten;
    let scenes = [
        // Nothing drawn before the layer: the destination is transparent.
        (
            "darken on an empty frame",
            vec![layer(darken, 4.0, Color::rgb(200, 90, 30))],
        ),
        // The second layer must blend with the first one's result.
        (
            "overlapping darken layers",
            vec![
                base.clone(),
                layer(darken, 4.0, Color::rgb(200, 90, 30)),
                layer(darken, 16.0, Color::rgb(90, 220, 120)),
            ],
        ),
        (
            "lighten then darken",
            vec![
                base.clone(),
                layer(lighten, 4.0, Color::rgb(250, 60, 30)),
                layer(darken, 16.0, Color::rgb(30, 240, 90)),
            ],
        ),
    ];
    let config = FrameConfig::new(48, 32, 0, 30.0);
    let cpu = TinySkiaBackend::new();
    for (name, nodes) in scenes {
        let scene = Scene { nodes };
        assert!(gpu_supports_scene(&scene), "{name}: left the GPU path");
        let gpu_image = gpu.render_frame(&scene, &config).unwrap();
        let cpu_image = cpu.render_frame(&scene, &config).unwrap();
        let max_diff = gpu_image
            .pixels()
            .zip(cpu_image.pixels())
            .flat_map(|(g, c)| (0..4).map(move |i| g[i].abs_diff(c[i])))
            .max()
            .unwrap();
        assert!(max_diff <= 2, "{name}: GPU differs from CPU by {max_diff}");
    }
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

/// A layer the GPU cannot render: there is no colour key kernel.
///
/// Alone it falls back to the CPU as a whole frame; next to GPU content the
/// planner gives it a bounded CPU island.
fn cpu_only_layer(x: f32, y: f32, side: f32, fill: Color) -> SceneNode {
    SceneNode::Layer {
        opacity: 1.0,
        blend_mode: crate::scene::BlendMode::Normal,
        clip: None,
        mask: None,
        mask_mode: crate::scene::MaskMode::Alpha,
        // Wider than the GPU box blur supports.
        filters: vec![crate::scene::SceneFilter::BoxBlur { radius: 2001.0 }],
        shadow: None,
        children: vec![SceneNode::Rect {
            x,
            y,
            w: side,
            h: side,
            fill,
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        }],
    }
}

fn cpu_fallback_scene() -> Scene {
    Scene {
        nodes: vec![cpu_only_layer(8.0, 8.0, 32.0, Color::rgb(240, 160, 40))],
    }
}

fn island_scene() -> Scene {
    Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 64.0,
                h: 64.0,
                fill: Color::rgb(15, 22, 38),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            cpu_only_layer(8.0, 8.0, 24.0, Color::rgb(65, 195, 240)),
        ],
    }
}

#[test]
fn fallback_breakdown_counts_whole_frame_fallbacks_by_category() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping fallback breakdown test");
        return;
    };
    let cfg = FrameConfig::new(64, 64, 0, 30.0);
    gpu.render_frame(&cpu_fallback_scene(), &cfg).unwrap();
    gpu.render_frame(&island_scene(), &cfg).unwrap();

    let breakdown = gpu.fallback_breakdown();
    assert_eq!(breakdown.unsupported_content, 1, "{breakdown:?}");
    assert_eq!(breakdown.total(), gpu.render_stats().cpu_fallback_frames);
    // The island frame still rendered on the GPU, so it is not a fallback.
    assert_eq!(gpu.cpu_island_frames(), 1);
}

#[test]
fn strict_gpu_mode_reports_a_missing_asset_as_itself() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping strict GPU missing asset test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cfg = FrameConfig::new(64, 64, 0, 30.0);
    let image = SceneNode::Image {
        src: "/nonexistent/rust-motion-missing.png".into(),
        x: 0.0,
        y: 0.0,
        w: 32.0,
        h: 32.0,
        fit: crate::scene::ImageFit::Fill,
        opacity: 1.0,
    };
    let group = |opacity: f32, child: &SceneNode| SceneNode::Group {
        transform: Default::default(),
        opacity,
        children: vec![child.clone()],
    };
    let layer = |opacity: f32, filters: Vec<crate::scene::SceneFilter>| SceneNode::Layer {
        opacity,
        blend_mode: crate::scene::BlendMode::Normal,
        clip: None,
        mask: None,
        mask_mode: crate::scene::MaskMode::Alpha,
        filters,
        shadow: None,
        children: vec![image.clone()],
    };
    let rect = SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: 16.0,
        h: 16.0,
        fill: Color::rgb(15, 22, 38),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    let wide_blur = vec![crate::scene::SceneFilter::BoxBlur { radius: 2001.0 }];
    let text = SceneNode::Text {
        x: 4.0,
        y: 24.0,
        content: "missing".into(),
        font_size: 20.0,
        color: Color::rgb(240, 240, 240),
        font_weight: 400,
        font_sources: vec!["/nonexistent/rust-motion-missing.ttf".into()],
    };
    let cases = [
        ("top", vec![image.clone()]),
        ("font", vec![text.clone()]),
        ("font in a group", vec![rect.clone(), group(0.5, &text)]),
        ("group", vec![group(1.0, &image)]),
        ("beside a group", vec![image.clone(), group(0.5, &rect)]),
        ("in a layer", vec![rect.clone(), layer(0.5, Vec::new())]),
        ("in a CPU layer", vec![rect.clone(), layer(1.0, wide_blur)]),
        (
            "beside a CPU layer",
            vec![
                image.clone(),
                cpu_only_layer(8.0, 8.0, 24.0, Color::rgb(65, 195, 240)),
            ],
        ),
    ];

    let mut wrong = Vec::new();
    for (name, nodes) in cases {
        let scene = Scene { nodes };
        let mut check = |path: &str, result: Result<(), RasterError>| {
            let message = result.expect_err("a missing asset must fail").to_string();
            if !message.contains("rust-motion-missing") || message.contains("strict GPU mode") {
                wrong.push(format!("{name} via {path}: {message}"));
            }
        };
        check("render_frame", gpu.render_frame(&scene, &cfg).map(drop));
        check(
            "render_stream",
            gpu.render_stream(
                1,
                &|_| Ok(scene.clone()),
                &|_| cfg.clone(),
                &mut |_: u32, _: &[u8]| Ok(()),
            ),
        );
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn strict_gpu_mode_refuses_cpu_fallback_and_cpu_islands() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping strict GPU mode test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    assert!(gpu.is_strict_gpu());
    let cfg = FrameConfig::new(64, 64, 7, 30.0);

    let supported = Scene {
        nodes: vec![SceneNode::Rect {
            x: 4.0,
            y: 4.0,
            w: 40.0,
            h: 40.0,
            fill: Color::rgb(60, 200, 140),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 6.0,
        }],
    };
    gpu.render_frame(&supported, &cfg)
        .expect("strict mode must render GPU-supported scenes");

    let error = gpu
        .render_frame(&cpu_fallback_scene(), &cfg)
        .expect_err("strict mode must refuse a whole-frame CPU fallback");
    let message = error.to_string();
    assert!(
        matches!(error, RasterError::Frame { frame: 7, .. }),
        "{message}"
    );
    assert!(message.contains("strict GPU mode"), "{message}");
    assert!(message.contains("unsupported_content"), "{message}");

    let message = gpu
        .render_frame(&island_scene(), &cfg)
        .expect_err("strict mode must refuse a bounded CPU island")
        .to_string();
    assert!(message.contains("cpu_island"), "{message}");

    let stream_error = gpu
        .render_stream(
            3,
            &|_| Ok(cpu_fallback_scene()),
            &|f| FrameConfig::new(64, 64, f, 30.0),
            &mut |_f, _rgba: &[u8]| Ok(()),
        )
        .expect_err("strict mode must refuse CPU fallback while streaming");
    assert!(stream_error.to_string().contains("strict GPU mode"));

    let stats = gpu.render_stats();
    assert_eq!(stats.cpu_fallback_frames, 0);
    assert_eq!(gpu.cpu_island_frames(), 0);
    assert_eq!(gpu.fallback_breakdown().total(), 0);
}

#[test]
fn dense_text_frame_grows_the_atlas_instead_of_falling_back() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping dense text atlas test");
        return;
    };
    // 80 distinct 56 px strings, as in a 4K text-heavy frame, need more room
    // than the initial 2048² atlas packs.
    let scene = Scene {
        nodes: (0..80u32)
            .map(|index| SceneNode::Text {
                x: (index % 8) as f32 * 80.0,
                y: 60.0 + (index / 8) as f32 * 30.0,
                content: format!("Atlas text {index:02} frame 0"),
                font_size: 56.0,
                color: Color::WHITE,
                font_weight: 400,
                font_sources: Vec::new(),
            })
            .collect(),
    };
    if gpu.ctx.max_texture_dimension_2d <= 2048 {
        println!("adapter textures cannot exceed 2048; skipping dense text atlas test");
        return;
    }
    let cfg = FrameConfig::new(640, 360, 0, 30.0);
    let image = gpu.render_frame(&scene, &cfg).unwrap();

    assert_eq!(
        gpu.fallback_breakdown().total(),
        0,
        "{:?}",
        gpu.last_cpu_fallback_reason()
    );
    assert_eq!(gpu.render_stats().gpu_frames, 1);
    let atlas = gpu.fallback.take_text_atlas_snapshot();
    assert!(
        atlas.width > 2048,
        "the atlas should have grown: {}",
        atlas.width
    );
    assert!(atlas.width <= gpu.ctx.max_texture_dimension_2d);

    let cpu = TinySkiaBackend::new().render_frame(&scene, &cfg).unwrap();
    let alpha_error: u64 = image
        .pixels()
        .zip(cpu.pixels())
        .map(|(gpu, cpu)| (i16::from(gpu[3]) - i16::from(cpu[3])).unsigned_abs() as u64)
        .sum();
    let mean_alpha_error = alpha_error as f64 / f64::from(640 * 360);
    assert!(
        mean_alpha_error < 12.0,
        "GPU/CPU text alpha mean error was {mean_alpha_error}"
    );
}

/// Direct (2r + 1)-tap box blur along one axis, edge taps counted as zero.
fn reference_box_blur(src: &[u8], width: u32, height: u32, radius: u32, vertical: bool) -> Vec<u8> {
    let (w, h, r) = (width as i64, height as i64, radius as i64);
    let kernel = 2 * radius + 1;
    let mut out = vec![0u8; src.len()];
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0u32; 4];
            for d in -r..=r {
                let (sx, sy) = if vertical { (x, y + d) } else { (x + d, y) };
                if sx < 0 || sx >= w || sy < 0 || sy >= h {
                    continue;
                }
                let i = ((sy * w + sx) * 4) as usize;
                for c in 0..4 {
                    acc[c] += u32::from(src[i + c]);
                }
            }
            let o = ((y * w + x) * 4) as usize;
            for c in 0..4 {
                out[o + c] = (acc[c] / kernel) as u8;
            }
        }
    }
    out
}

#[test]
fn box_blur_kernel_matches_the_direct_sum_for_any_radius() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping box blur kernel test");
        return;
    };
    // Odd sizes so segments of 64 end mid-line and lines are shorter than
    // the largest window.
    let (width, height) = (150u32, 71u32);
    let src: Vec<u8> = (0..width * height * 4)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let (_src_tex, src_view) = gpu.upload_rgba_texture(width, height, &src, "blur_src");
    for radius in [0u32, 1, 37, 128] {
        for vertical in [false, true] {
            let (dst_tex, dst_view) = gpu.create_compute_texture(width, height, "blur_dst");
            let mut encoder = gpu
                .ctx
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            gpu.encode_box_blur_compute(
                &mut encoder,
                &src_view,
                &dst_view,
                width,
                height,
                radius,
                vertical,
                false,
            );
            gpu.ctx.queue.submit(Some(encoder.finish()));
            let (image, _) = gpu.readback_texture(&dst_tex, width, height).unwrap();
            let expected = reference_box_blur(&src, width, height, radius, vertical);
            let mismatches = image
                .as_raw()
                .iter()
                .zip(&expected)
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(mismatches, 0, "radius {radius}, vertical {vertical}");
        }
    }
}

fn blur_layer_scene(frame: u32) -> Scene {
    Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 64.0,
                h: 64.0,
                fill: Color::rgb(12, 16, 24),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![crate::scene::SceneFilter::Blur { sigma: 1.5 }],
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 8.0 + frame as f32 * 3.0,
                    y: 16.0,
                    w: 24.0,
                    h: 24.0,
                    fill: Color::rgb(200, 80, 120),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    }
}

fn plain_rect_scene(frame: u32) -> Scene {
    Scene {
        nodes: vec![SceneNode::Rect {
            x: 4.0 + frame as f32,
            y: 4.0,
            w: 40.0,
            h: 30.0,
            fill: Color::rgb(60, 200, 140),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 6.0,
        }],
    }
}

#[test]
fn general_dag_route_matches_plan_shapes() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping plan route test");
        return;
    };
    let cfg = FrameConfig::new(64, 64, 0, 30.0);
    let route = |scene: &Scene| {
        let plan = gpu.compile_render_plan(scene, &cfg).unwrap();
        super::executor::plan_uses_general_dag(&plan)
    };
    assert!(
        route(&blur_layer_scene(0)),
        "a blur layer needs compute passes"
    );
    assert!(
        route(&island_scene()),
        "a bounded CPU island composites on the GPU"
    );
    assert!(
        !route(&plain_rect_scene(0)),
        "one raster pass is a fast path"
    );
    assert!(
        !route(&cpu_fallback_scene()),
        "a full-frame CPU island is a fast path"
    );
}

/// A bounded CPU island whose content and position change with the frame.
fn moving_island_scene(frame: u32) -> Scene {
    let mut scene = island_scene();
    scene.nodes[1] = cpu_only_layer(
        4.0 + (frame % 16) as f32,
        8.0,
        24.0,
        Color::rgb(65, 195, frame as u8),
    );
    scene
}

#[test]
fn stream_renders_island_frames_on_workers_in_order() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping island worker test");
        return;
    };
    let Ok(reference) = WgpuBackend::new() else {
        return;
    };
    // Mostly island frames, so several render at once and reach the GPU out
    // of queue order, with ring and deferred multi-pass frames in between.
    let scene_for = |frame: u32| match frame % 6 {
        2 => plain_rect_scene(frame),
        5 => blur_layer_scene(frame),
        _ => moving_island_scene(frame),
    };
    let total = 36;
    let mut frames: Vec<(u32, Vec<u8>)> = Vec::new();
    gpu.render_stream(
        total,
        &|f| Ok(scene_for(f)),
        &|f| FrameConfig::new(64, 64, f, 30.0),
        &mut |f, rgba: &[u8]| {
            frames.push((f, rgba.to_vec()));
            Ok(())
        },
    )
    .unwrap();

    assert_eq!(
        frames.iter().map(|(f, _)| *f).collect::<Vec<_>>(),
        (0..total).collect::<Vec<_>>()
    );
    for (f, streamed) in &frames {
        let expected = reference
            .render_frame(&scene_for(*f), &FrameConfig::new(64, 64, *f, 30.0))
            .unwrap();
        assert_eq!(
            streamed,
            expected.as_raw(),
            "frame {f} differs from render_frame"
        );
    }
    assert_eq!(gpu.cpu_island_frames(), 24);
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn island_frame_due_before_its_worker_finishes_renders_in_place() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping late island test");
        return;
    };
    let cfg = FrameConfig::new(64, 64, 7, 30.0);
    let scene = moving_island_scene(7);
    let plan = gpu.compile_render_plan(&scene, &cfg).unwrap();
    let jobs = executor::IslandJob::from_plan(&plan);
    assert_eq!(jobs.len(), 1);
    // The worker answers only after the frame is due, so it cannot have been
    // submitted to a ring slot and the drain renders it itself.
    let (tx, rx) = std::sync::mpsc::channel();
    let cpu = TinySkiaBackend::new();
    let worker = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        let _ = tx.send(executor::IslandJob::render_all(&jobs, &cpu, 30.0));
    });
    let frame = PendingFrame::Island(Box::new(PendingIslandFrame {
        frame_idx: 7,
        plan,
        cfg: cfg.clone(),
        rx,
        ready: None,
        frame_started: Instant::now(),
        scene_eval_ns: 0,
        plan_compile_ns: 0,
    }));
    let res = GpuFrameResources::new(&gpu.ctx.device, 64, 64, false);
    let mut delivered = Vec::new();
    gpu.drain_pending(
        frame,
        &res,
        64,
        64,
        &mut Vec::new(),
        &mut |f, rgba: &[u8]| {
            delivered.push((f, rgba.to_vec()));
            Ok(())
        },
    )
    .unwrap();
    worker.join().unwrap();

    let expected = WgpuBackend::new()
        .unwrap()
        .render_frame(&scene, &cfg)
        .unwrap();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].0, 7);
    assert_eq!(&delivered[0].1, expected.as_raw());
}

#[test]
fn stream_pipelines_multi_pass_frames_in_order() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping multi-pass pipelining test");
        return;
    };
    let Ok(reference) = WgpuBackend::new() else {
        return;
    };
    // Deferred multi-pass frames, ring frames, CPU fallback frames on worker
    // threads and island frames, interleaved so every kind follows every other.
    let scene_for = |frame: u32| match frame % 4 {
        0 => blur_layer_scene(frame),
        1 => plain_rect_scene(frame),
        2 => cpu_fallback_scene(),
        _ => island_scene(),
    };
    let total = 12;
    let mut frames: Vec<(u32, Vec<u8>)> = Vec::new();
    gpu.render_stream(
        total,
        &|f| Ok(scene_for(f)),
        &|f| FrameConfig::new(64, 64, f, 30.0),
        &mut |f, rgba: &[u8]| {
            frames.push((f, rgba.to_vec()));
            Ok(())
        },
    )
    .unwrap();

    assert_eq!(
        frames.iter().map(|(f, _)| *f).collect::<Vec<_>>(),
        (0..total).collect::<Vec<_>>()
    );
    for (f, streamed) in &frames {
        let expected = reference
            .render_frame(&scene_for(*f), &FrameConfig::new(64, 64, *f, 30.0))
            .unwrap();
        assert_eq!(
            streamed,
            expected.as_raw(),
            "frame {f} differs from render_frame"
        );
    }
    assert_eq!(
        gpu.render_stats().cpu_fallback_frames,
        3,
        "the whole-frame fallbacks"
    );
    assert_eq!(gpu.cpu_island_frames(), 3, "the island frames");
}

#[test]
fn pooled_multi_pass_textures_do_not_leak_earlier_frames() {
    use crate::render_ir::{
        CapabilityFlags, ClearOp, ColorMetadata, ExecutionPlan, PassId, PassNode, PassOp,
        PixelFormat, RenderExecutor, RenderGraph, ResourceDesc, ResourceId, ResourceLifetime,
        TextureUsage,
    };

    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping pooled texture test");
        return;
    };
    let resource = |id, label: &str, size, lifetime| ResourceDesc {
        id: ResourceId(id),
        label: label.into(),
        width: size,
        height: size,
        format: PixelFormat::Rgba8Unorm,
        color: ColorMetadata::srgb_premultiplied(),
        sample_count: 1,
        usage: TextureUsage::RENDER_TARGET
            .union(TextureUsage::SAMPLED)
            .union(TextureUsage::COPY_SRC)
            .union(TextureUsage::COPY_DST),
        lifetime,
    };
    // A copy writes only its source's rectangle, so the rest of the output
    // keeps whatever the texture held before.
    let mut graph = RenderGraph::new(64, 64);
    graph.add_resource(resource(0, "out", 64, ResourceLifetime::Output));
    graph.add_resource(resource(1, "tile", 16, ResourceLifetime::Transient));
    graph.set_output(ResourceId(0));
    graph.add_pass(PassNode {
        id: PassId(0),
        label: "tile".into(),
        op: PassOp::Raster2D {
            scene: plain_rect_scene(0),
            clear: ClearOp::Clear(Color::TRANSPARENT),
            path_mask: None,
        },
        reads: Vec::new(),
        writes: vec![ResourceId(1)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
    });
    graph.add_pass(PassNode {
        id: PassId(1),
        label: "place".into(),
        op: PassOp::Copy {
            source: ResourceId(1),
            dst_origin: [16, 16],
        },
        reads: vec![ResourceId(1)],
        writes: vec![ResourceId(0)],
        order_deps: Vec::new(),
        required_capabilities: CapabilityFlags::COPY_OP,
    });
    let plan = ExecutionPlan::compile(graph).expect("valid plan");
    assert!(executor::plan_uses_general_dag(&plan));

    let cfg = FrameConfig::new(64, 64, 0, 30.0);
    // Blurred frames return opaque 64x64 textures to the pool.
    for frame in 0..3 {
        gpu.render_frame(&blur_layer_scene(frame), &cfg).unwrap();
    }
    let (reused, _) = gpu.execute_plan(&plan, &cfg).unwrap();
    let (fresh, _) = WgpuBackend::new()
        .unwrap()
        .execute_plan(&plan, &cfg)
        .unwrap();
    assert_eq!(reused.as_raw(), fresh.as_raw());
    assert!(
        reused
            .enumerate_pixels()
            .filter(|(x, y, _)| !(16..32).contains(x) || !(16..32).contains(y))
            .all(|(_, _, pixel)| pixel[3] == 0),
        "pixels outside the copied tile must stay transparent"
    );
}

/// Largest channel difference and the share of differing bytes.
fn byte_diff(a: &[u8], b: &[u8]) -> (u8, f64) {
    assert_eq!(a.len(), b.len());
    let mut max = 0;
    let mut differing = 0usize;
    for (x, y) in a.iter().zip(b) {
        let d = x.abs_diff(*y);
        max = max.max(d);
        differing += usize::from(d != 0);
    }
    (max, differing as f64 / a.len() as f64)
}

#[test]
fn gpu_fractal_noise_matches_the_cpu_generator() {
    use crate::vfx::{FractalNoise, FractalNoiseType, FractalType};
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping GPU fractal noise parity test");
        return;
    };
    let (w, h) = (100u32, 64u32);
    // Larger than the surface on the right, offset on the left and top, so
    // both the clipped and the transparent cases run.
    let origin = [-5, 3];
    let size = [97, 70];
    for noise_type in [
        FractalNoiseType::Perlin,
        FractalNoiseType::Simplex,
        FractalNoiseType::Cellular,
    ] {
        for fractal_type in [
            FractalType::Basic,
            FractalType::Turbulent,
            FractalType::Stringy,
        ] {
            let config = FractalNoise {
                noise_type,
                fractal_type,
                contrast: 1.3,
                brightness: -0.1,
                complexity: 5,
                scale_x: 23.0,
                scale_y: 17.0,
                evolution: 2.7,
                seed: 11,
            };
            let mut expected = vec![0u8; (w * h * 4) as usize];
            crate::vfx::write_fractal_noise_window(&mut expected, w, &config, origin, size);

            let (texture, view) = gpu.create_compute_texture(w, h, "noise_parity");
            let mut encoder = gpu
                .ctx
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            gpu.encode_fractal_noise(&mut encoder, &view, w, h, &config, origin, size, None);
            gpu.ctx.queue.submit(Some(encoder.finish()));
            let (actual, _) = gpu.readback_texture(&texture, w, h).unwrap();

            let (max, share) = byte_diff(actual.as_raw(), &expected);
            assert!(
                max <= 1 && share < 0.01,
                "{noise_type:?}/{fractal_type:?}: max diff {max}, {:.3}% bytes differ",
                share * 100.0
            );
        }
    }
}

fn gpu_noise_scene(frame: u32) -> Scene {
    Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 128.0,
                h: 96.0,
                fill: Color::rgb(15, 22, 38),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::FractalNoise {
                x: -6.3 + (frame % 8) as f32,
                y: 10.5,
                w: 80.0,
                h: 60.4,
                noise_type: Default::default(),
                fractal_type: Default::default(),
                contrast: 1.0,
                brightness: 0.0,
                complexity: 3,
                scale_x: 24.0,
                scale_y: 24.0,
                evolution: frame as f32 * 0.25,
                seed: 9,
                opacity: 0.85,
            },
            SceneNode::Rect {
                x: 70.0,
                y: 40.0,
                w: 40.0,
                h: 40.0,
                fill: Color::rgb(60, 200, 140),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
        ],
    }
}

#[test]
fn gpu_frames_generate_fractal_noise_without_a_cpu_island() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping GPU fractal noise frame test");
        return;
    };
    let cpu = TinySkiaBackend::headless();
    let cfg = FrameConfig::new(128, 96, 0, 30.0);
    let scene = gpu_noise_scene(3);
    let expected = cpu.render_frame(&scene, &cfg).unwrap();
    let actual = gpu.render_frame(&scene, &cfg).unwrap();

    assert_eq!(gpu.cpu_island_frames(), 0);
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
    assert_eq!(gpu.compute_pass_count(), 1);
    let (max, _) = byte_diff(actual.as_raw(), expected.as_raw());
    assert!(max <= 2, "GPU noise frame differs from the CPU by {max}");
}

#[test]
fn stream_generates_fractal_noise_on_the_gpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping GPU fractal noise stream test");
        return;
    };
    let cpu = TinySkiaBackend::headless();
    let config = |f| FrameConfig::new(128, 96, f, 30.0);
    let mut delivered = Vec::new();
    gpu.render_stream(
        12,
        &|f| Ok(gpu_noise_scene(f)),
        &config,
        &mut |f, rgba: &[u8]| {
            delivered.push((f, rgba.to_vec()));
            Ok(())
        },
    )
    .unwrap();

    assert_eq!(
        delivered.iter().map(|(f, _)| *f).collect::<Vec<_>>(),
        (0..12).collect::<Vec<_>>()
    );
    for (f, rgba) in &delivered {
        let expected = cpu.render_frame(&gpu_noise_scene(*f), &config(*f)).unwrap();
        let (max, _) = byte_diff(rgba, expected.as_raw());
        assert!(max <= 2, "frame {f}: differs from the CPU by {max}");
    }
    assert_eq!(gpu.cpu_island_frames(), 0);
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn gpu_compute_lut3d_layer_matches_cpu_without_fallback() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping GPU LUT3D test");
        return;
    };
    let cpu = TinySkiaBackend::headless();
    let cfg = FrameConfig::new(128, 96, 0, 30.0);

    for tetrahedral in [false, true] {
        let scene = Scene {
            nodes: vec![
                SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 128.0,
                    h: 96.0,
                    fill: Color::rgb(24, 30, 46),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                },
                SceneNode::Layer {
                    opacity: 0.9,
                    blend_mode: crate::scene::BlendMode::Normal,
                    clip: None,
                    mask: None,
                    mask_mode: crate::scene::MaskMode::Alpha,
                    filters: vec![crate::scene::SceneFilter::Lut3D {
                        cube_content: "kodak_portra_400".into(),
                        amount: 0.85,
                        tetrahedral,
                    }],
                    shadow: None,
                    children: vec![
                        SceneNode::Rect {
                            x: 12.0,
                            y: 12.0,
                            w: 44.0,
                            h: 72.0,
                            fill: Color::rgb(230, 90, 60),
                            stroke: None,
                            stroke_width: 0.0,
                            corner_radius: 0.0,
                        },
                        SceneNode::Rect {
                            x: 68.0,
                            y: 12.0,
                            w: 48.0,
                            h: 72.0,
                            fill: Color::rgba(40, 180, 210, 200),
                            stroke: None,
                            stroke_width: 0.0,
                            corner_radius: 0.0,
                        },
                    ],
                },
            ],
        };
        let expected = cpu.render_frame(&scene, &cfg).unwrap();
        let actual = gpu.render_frame(&scene, &cfg).unwrap();
        let (max, mean) = byte_diff(actual.as_raw(), expected.as_raw());
        assert!(
            max <= 2 && mean < 0.5,
            "LUT3D (tetrahedral={tetrahedral}) diff too high: max={max}, mean={mean:.3}"
        );
    }
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
    assert_eq!(gpu.cpu_island_frames(), 0);
    assert!(gpu.compute_pass_count() >= 2);
}

#[test]
fn gpu_compute_resample_matches_cpu_reference() {
    use crate::render_ir::{
        CapabilityFlags, ClearOp, ColorMetadata, CpuReferenceExecutor, ExecutionPlan, PassId,
        PassNode, PassOp, PixelFormat, RenderExecutor, RenderGraph, ResourceDesc, ResourceId,
        ResourceLifetime, TextureUsage, KERNEL_RESAMPLE, RESAMPLE_MODE_BICUBIC,
        RESAMPLE_MODE_BILINEAR,
    };

    let Ok(wgpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping GPU resample test");
        return;
    };
    let cpu_backend = TinySkiaBackend::headless();
    let cpu_exec = CpuReferenceExecutor::new(&cpu_backend);

    let make_desc =
        |id: u32, label: &str, w: u32, h: u32, lifetime: ResourceLifetime| ResourceDesc {
            id: ResourceId(id),
            label: label.into(),
            width: w,
            height: h,
            format: PixelFormat::Rgba8Unorm,
            color: ColorMetadata::srgb_premultiplied(),
            sample_count: 1,
            usage: TextureUsage::RENDER_TARGET
                .union(TextureUsage::STORAGE)
                .union(TextureUsage::SAMPLED)
                .union(TextureUsage::COPY_SRC),
            lifetime,
        };

    for (sw, sh, dw, dh, mode) in [
        (16, 12, 48, 36, RESAMPLE_MODE_BILINEAR),
        (16, 12, 48, 36, RESAMPLE_MODE_BICUBIC),
        (40, 30, 17, 13, RESAMPLE_MODE_BILINEAR),
        (40, 30, 17, 13, RESAMPLE_MODE_BICUBIC),
    ] {
        let mut graph = RenderGraph::new(dw, dh);
        graph.add_resource(make_desc(0, "out", dw, dh, ResourceLifetime::Output));
        graph.add_resource(make_desc(1, "src", sw, sh, ResourceLifetime::Transient));
        graph.set_output(ResourceId(0));
        graph.add_pass(PassNode {
            id: PassId(0),
            label: "pattern".into(),
            op: PassOp::Raster2D {
                scene: Scene {
                    nodes: vec![
                        SceneNode::Rect {
                            x: 0.0,
                            y: 0.0,
                            w: sw as f32 * 0.5,
                            h: sh as f32,
                            fill: Color::rgb(230, 80, 50),
                            stroke: None,
                            stroke_width: 0.0,
                            corner_radius: 0.0,
                        },
                        SceneNode::Rect {
                            x: sw as f32 * 0.5,
                            y: 0.0,
                            w: sw as f32 * 0.5,
                            h: sh as f32 * 0.5,
                            fill: Color::rgba(40, 190, 220, 180),
                            stroke: None,
                            stroke_width: 0.0,
                            corner_radius: 0.0,
                        },
                    ],
                },
                clear: ClearOp::Clear(Color::TRANSPARENT),
                path_mask: None,
            },
            reads: Vec::new(),
            writes: vec![ResourceId(1)],
            order_deps: Vec::new(),
            required_capabilities: CapabilityFlags::RASTER_2D_ANALYTIC,
        });
        graph.add_pass(PassNode {
            id: PassId(1),
            label: "resample".into(),
            op: PassOp::Compute {
                kernel: KERNEL_RESAMPLE.into(),
                workgroups: [dw.div_ceil(8), dh.div_ceil(8), 1],
                params: vec![mode],
            },
            reads: vec![ResourceId(1)],
            writes: vec![ResourceId(0)],
            order_deps: Vec::new(),
            required_capabilities: CapabilityFlags::COMPUTE_PASS,
        });

        let plan = ExecutionPlan::compile(graph).unwrap();
        let cfg = FrameConfig::new(dw, dh, 0, 30.0);
        let (cpu_img, _) = cpu_exec.execute_plan(&plan, &cfg).unwrap();
        let (gpu_img, gpu_report) = wgpu.execute_plan(&plan, &cfg).unwrap();
        assert_eq!(gpu_report.compute_passes, 1);
        let (max, _) = byte_diff(gpu_img.as_raw(), cpu_img.as_raw());
        assert!(
            max <= 1,
            "resample {sw}x{sh}->{dw}x{dh} mode={mode}: max diff {max}"
        );
    }
}

#[test]
fn gpu_shadow_and_ca_layers_render_natively() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping shadow and aberration test");
        return;
    };
    let cpu = TinySkiaBackend::headless();
    let cfg = FrameConfig::new(256, 192, 0, 30.0);

    let shadow_scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 256.0,
                h: 192.0,
                fill: Color::rgb(18, 24, 40),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: Vec::new(),
                shadow: Some(crate::scene::SceneShadow {
                    offset_x: 6.0,
                    offset_y: 8.0,
                    blur_sigma: 3.0,
                    color: Color::rgba(0, 0, 0, 180),
                }),
                children: vec![SceneNode::Rect {
                    x: 40.0,
                    y: 40.0,
                    w: 48.0,
                    h: 32.0,
                    fill: Color::rgb(230, 90, 60),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };

    let ca_scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 256.0,
                h: 192.0,
                fill: Color::rgb(18, 24, 40),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::Layer {
                opacity: 1.0,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![crate::scene::SceneFilter::ChromaticAberration {
                    offset_x: 4.0,
                    offset_y: 2.0,
                    angle_rad: 0.4,
                }],
                shadow: None,
                children: vec![SceneNode::Rect {
                    x: 60.0,
                    y: 50.0,
                    w: 40.0,
                    h: 40.0,
                    fill: Color::rgb(220, 220, 220),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }],
            },
        ],
    };

    for (name, scene) in [("shadow", &shadow_scene), ("ca", &ca_scene)] {
        let expected = cpu.render_frame(scene, &cfg).unwrap();
        let actual = gpu.render_frame(scene, &cfg).unwrap();
        assert_eq!(gpu.render_stats().cpu_fallback_frames, 0, "{name}");
        assert_eq!(gpu.cpu_island_frames(), 0, "{name}");
        let (max, _) = byte_diff(actual.as_raw(), expected.as_raw());
        assert!(max <= 2, "{name} differs from the CPU reference by {max}");
    }
}

#[test]
fn offscreen_layer_and_gpu_native_slots_do_not_allocate_readback_buffer() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping lazy readback test");
        return;
    };
    let layer = gpu.offscreen_layer_slot(128, 96);
    assert!(
        layer.lock().unwrap().existing_readback().is_none(),
        "offscreen layer slot must not eagerly allocate a readback buffer"
    );

    let scene = Scene {
        nodes: vec![SceneNode::Rect {
            x: 0.0,
            y: 0.0,
            w: 128.0,
            h: 96.0,
            fill: Color::rgb(40, 120, 220),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        }],
    };
    gpu.render_frame_gpu(&scene, &FrameConfig::new(128, 96, 0, 30.0), |_, w, h| {
        assert_eq!((w, h), (128, 96));
    })
    .unwrap();
    let pool = gpu.frame_resources.lock().unwrap();
    let res = pool.get(&(128, 96)).unwrap().lock().unwrap();
    assert!(res.existing_slot(0).unwrap().existing_readback().is_none());
    assert!(
        res.existing_slot(1).is_none(),
        "single-frame render_frame_gpu must not allocate ring slot 1"
    );
}

#[test]
fn lut3d_table_buffer_cache_reuses_gpu_buffer() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping LUT3D cache test");
        return;
    };
    let lut = crate::lut3d::Lut3d::kodak_portra_400();
    let params = crate::render_ir::decode_lut3d_params(&crate::render_ir::encode_lut3d_params(
        &lut, 1.0, true,
    ))
    .unwrap();
    let lut3d = gpu
        .ctx
        .compute
        .lut3d(&gpu.ctx.device, gpu.ctx.pipeline_cache());
    let first = lut3d.table_buffer(&gpu.ctx.device, &params);
    let second = lut3d.table_buffer(&gpu.ctx.device, &params);
    assert!(
        Arc::ptr_eq(&first, &second),
        "identical LUT must reuse cached GPU buffer"
    );
}

#[test]
fn gpu_separable_blend_modes_match_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping separable blend parity test");
        return;
    };
    let layer =
        |blend_mode: crate::scene::BlendMode, x: f32, fill: Color, opacity: f32| SceneNode::Layer {
            opacity,
            blend_mode,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: Vec::new(),
            shadow: None,
            children: vec![SceneNode::Rect {
                x,
                y: 4.0,
                w: 24.0,
                h: 24.0,
                fill,
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        };
    let modes = [
        crate::scene::BlendMode::Overlay,
        crate::scene::BlendMode::HardLight,
        crate::scene::BlendMode::ColorDodge,
        crate::scene::BlendMode::ColorBurn,
        crate::scene::BlendMode::SoftLight,
        crate::scene::BlendMode::Difference,
        crate::scene::BlendMode::Exclusion,
    ];
    let config = FrameConfig::new(48, 32, 0, 30.0);
    let cpu = TinySkiaBackend::new();

    for mode in modes {
        // Test translucent backdrop + dark/mid/bright/extreme source channels,
        // overlapping blended layers, and empty backdrop edge case.
        let scenes = [
            (
                format!("{mode:?} on empty frame"),
                vec![layer(mode, 4.0, Color::rgba(200, 90, 30, 180), 0.85)],
            ),
            (
                format!("{mode:?} over translucent gradients/edges"),
                vec![
                    SceneNode::Rect {
                        x: 0.0,
                        y: 0.0,
                        w: 16.0,
                        h: 32.0,
                        fill: Color::rgba(0, 0, 0, 220),
                        stroke: None,
                        stroke_width: 0.0,
                        corner_radius: 0.0,
                    },
                    SceneNode::Rect {
                        x: 16.0,
                        y: 0.0,
                        w: 16.0,
                        h: 32.0,
                        fill: Color::rgba(40, 160, 220, 200),
                        stroke: None,
                        stroke_width: 0.0,
                        corner_radius: 0.0,
                    },
                    SceneNode::Rect {
                        x: 32.0,
                        y: 0.0,
                        w: 16.0,
                        h: 32.0,
                        fill: Color::rgba(255, 255, 255, 255),
                        stroke: None,
                        stroke_width: 0.0,
                        corner_radius: 0.0,
                    },
                    layer(mode, 4.0, Color::rgb(200, 90, 30), 0.75),
                    layer(mode, 16.0, Color::rgb(0, 128, 255), 0.8),
                ],
            ),
        ];
        for (name, nodes) in scenes {
            let scene = Scene { nodes };
            assert!(gpu_supports_scene(&scene), "{name}: left the GPU path");
            let gpu_image = gpu.render_frame(&scene, &config).unwrap();
            let cpu_image = cpu.render_frame(&scene, &config).unwrap();
            let max_diff = gpu_image
                .pixels()
                .zip(cpu_image.pixels())
                .flat_map(|(g, c)| (0..4).map(move |i| g[i].abs_diff(c[i])))
                .max()
                .unwrap();
            assert!(max_diff <= 3, "{name}: GPU differs from CPU by {max_diff}");
        }
    }
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn device_lost_marks_backend_and_returns_error() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping device_lost test");
        return;
    };
    assert!(!gpu.is_device_lost());
    assert!(gpu.device_lost_reason().is_none());

    gpu.ctx.device.destroy();
    gpu.ctx.device.poll(wgpu::Maintain::Wait);

    assert!(
        gpu.is_device_lost(),
        "destroying the device must trigger the device-lost flag"
    );
    assert!(
        gpu.device_lost_reason().is_some(),
        "destroying the device must record a reason"
    );

    let scene = Scene::new();
    let cfg = FrameConfig::new(32, 32, 0, 30.0);
    let err = gpu
        .render_frame(&scene, &cfg)
        .expect_err("render_frame must fail after device loss");
    assert!(
        matches!(err, RasterError::Gpu(ref msg) if msg.contains("device lost")),
        "unexpected error: {err:?}"
    );
    let gpu_err = gpu
        .render_frame_gpu(&scene, &cfg, |_, _, _| {})
        .expect_err("render_frame_gpu must fail after device loss");
    assert!(
        matches!(gpu_err, RasterError::Gpu(ref msg) if msg.contains("device lost")),
        "unexpected error: {gpu_err:?}"
    );
    assert_eq!(gpu.plan_cache_stats().entries, 0);
    assert_eq!(gpu.dag_texture_pool_bytes(), 0);
}

#[test]
fn plan_cache_handles_sequential_reverse_and_random_access() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping plan cache test");
        return;
    };
    let make_scene = |r: u8| Scene {
        nodes: vec![SceneNode::Rect {
            x: 8.0,
            y: 8.0,
            w: 32.0,
            h: 24.0,
            fill: Color::rgb(r, 120, 200),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        }],
    };
    let scenes = [make_scene(40), make_scene(120), make_scene(200)];
    let cfg = FrameConfig::new(64, 48, 0, 30.0);

    let sequential: Vec<_> = scenes
        .iter()
        .enumerate()
        .map(|(i, s)| {
            gpu.render_frame(s, &FrameConfig::new(64, 48, i as u32, 30.0))
                .unwrap()
        })
        .collect();
    assert_eq!(gpu.plan_cache_stats().misses, 3);
    assert_eq!(gpu.plan_cache_stats().hits, 0);

    for &idx in &[2usize, 1, 0, 2, 0, 1] {
        let img = gpu.render_frame(&scenes[idx], &cfg).unwrap();
        assert_eq!(img.as_raw(), sequential[idx].as_raw());
    }
    assert_eq!(gpu.plan_cache_stats().hits, 6);
    assert_eq!(gpu.plan_cache_stats().misses, 3);

    // ForceCpu override produces equivalent output without creating a second GPU device.
    let cpu_forced = gpu.with_execution_policy(ExecutionPolicy::ForceCpu);
    let img = cpu_forced.render_frame(&scenes[1], &cfg).unwrap();
    assert_eq!(img.as_raw(), sequential[1].as_raw());
}

#[test]
fn dag_texture_pool_enforces_byte_budget() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping dag texture pool budget test");
        return;
    };
    // Each 64x64 RGBA8 texture is 16,384 bytes; cap at 2 textures.
    let gpu = gpu.with_dag_texture_budget_bytes(32 * 1024);
    let (t1, v1) = gpu.create_compute_texture(64, 64, "t1");
    let (t2, v2) = gpu.create_compute_texture(64, 64, "t2");
    let (t3, v3) = gpu.create_compute_texture(64, 64, "t3");
    gpu.release_dag_texture(64, 64, t1, v1);
    gpu.release_dag_texture(64, 64, t2, v2);
    gpu.release_dag_texture(64, 64, t3, v3);
    assert!(gpu.dag_texture_pool_bytes() <= 32 * 1024);
    assert!(gpu.dag_texture_pool_evictions() >= 1);

    gpu.invalidate_plan_cache();
    assert_eq!(gpu.dag_texture_pool_bytes(), 0);
}

#[test]
fn gpu_extended_and_non_separable_blend_modes_match_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping extended blend parity test");
        return;
    };
    let layer =
        |blend_mode: crate::scene::BlendMode, x: f32, fill: Color, opacity: f32| SceneNode::Layer {
            opacity,
            blend_mode,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: Vec::new(),
            shadow: None,
            children: vec![SceneNode::Rect {
                x,
                y: 4.0,
                w: 24.0,
                h: 24.0,
                fill,
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }],
        };
    let modes = [
        crate::scene::BlendMode::LinearBurn,
        crate::scene::BlendMode::LinearDodge,
        crate::scene::BlendMode::VividLight,
        crate::scene::BlendMode::LinearLight,
        crate::scene::BlendMode::PinLight,
        crate::scene::BlendMode::HardMix,
        crate::scene::BlendMode::Subtract,
        crate::scene::BlendMode::Divide,
        crate::scene::BlendMode::DarkerColor,
        crate::scene::BlendMode::LighterColor,
        crate::scene::BlendMode::Hue,
        crate::scene::BlendMode::Saturation,
        crate::scene::BlendMode::Color,
        crate::scene::BlendMode::Luminosity,
    ];
    let config = FrameConfig::new(48, 32, 0, 30.0);
    let cpu = TinySkiaBackend::new();

    for mode in modes {
        let scene = Scene {
            nodes: vec![
                SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 24.0,
                    h: 32.0,
                    fill: Color::rgba(40, 160, 220, 220),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                },
                SceneNode::Rect {
                    x: 24.0,
                    y: 0.0,
                    w: 24.0,
                    h: 32.0,
                    fill: Color::rgba(190, 80, 140, 255),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                },
                layer(mode, 6.0, Color::rgb(200, 90, 30), 0.75),
                layer(mode, 20.0, Color::rgb(50, 210, 110), 0.8),
            ],
        };
        assert!(gpu_supports_scene(&scene), "{mode:?}: left the GPU path");
        let gpu_image = gpu.render_frame(&scene, &config).unwrap();
        let cpu_image = cpu.render_frame(&scene, &config).unwrap();
        let max_diff = gpu_image
            .pixels()
            .zip(cpu_image.pixels())
            .flat_map(|(g, c)| (0..4).map(move |i| g[i].abs_diff(c[i])))
            .max()
            .unwrap();
        assert!(
            max_diff <= 4,
            "{mode:?}: GPU differs from CPU by {max_diff}"
        );
    }
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn gpu_vector_shape_matches_cpu() {
    use rust_motion_doc::{Knot, Path as DocPath, PathOp, Subpath};
    use rust_motion_geom::Point;

    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping VectorShape parity test");
        return;
    };
    let subpath = Subpath {
        closed: true,
        knots: vec![
            Knot::smooth(
                Point::new(20.0, 48.0),
                Point::new(20.0, 20.0),
                Point::new(20.0, 76.0),
            ),
            Knot::smooth(
                Point::new(108.0, 48.0),
                Point::new(108.0, 76.0),
                Point::new(108.0, 20.0),
            ),
        ],
        op: PathOp::Combine,
    };
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 128.0,
                h: 96.0,
                fill: Color::rgb(16, 24, 40),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::VectorShape {
                path: DocPath::new(vec![subpath]),
                fill: Some(Color::rgba(80, 200, 140, 220)),
                stroke_color: Some(Color::rgb(255, 220, 80)),
                stroke_width: 3.0,
                opacity: 0.9,
            },
        ],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(128, 96, 0, 30.0);
    let cpu = TinySkiaBackend::new();
    let gpu_img = gpu.render_frame(&scene, &config).unwrap();
    let cpu_img = cpu.render_frame(&scene, &config).unwrap();
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);

    let interior_gpu = gpu_img.get_pixel(64, 48);
    let interior_cpu = cpu_img.get_pixel(64, 48);
    assert!(
        (0..4).all(|i| interior_gpu[i].abs_diff(interior_cpu[i]) <= 2),
        "VectorShape interior mismatch: gpu={interior_gpu:?} cpu={interior_cpu:?}"
    );
}

#[test]
fn gpu_animated_stroke_matches_cpu() {
    use rust_motion_paint::{BrushSettings, Stroke, StrokePoint};

    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping AnimatedStroke parity test");
        return;
    };
    let brush = BrushSettings {
        size: 12.0,
        color: [0.9, 0.3, 0.2, 1.0],
        ..BrushSettings::default()
    };
    let stroke = Stroke {
        brush,
        points: vec![
            StrokePoint::new(20.0, 48.0, 0.4),
            StrokePoint::new(64.0, 32.0, 0.8),
            StrokePoint::new(108.0, 56.0, 1.0),
        ],
    };
    let scene = Scene {
        nodes: vec![
            SceneNode::Rect {
                x: 0.0,
                y: 0.0,
                w: 128.0,
                h: 96.0,
                fill: Color::rgb(12, 18, 30),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            },
            SceneNode::AnimatedStroke {
                stroke,
                progress: 0.65,
                color: Some(Color::rgb(240, 180, 50)),
                opacity: 0.9,
            },
        ],
    };
    assert!(gpu_supports_scene(&scene));
    let config = FrameConfig::new(128, 96, 0, 30.0);
    let cpu = TinySkiaBackend::new();
    let gpu_img = gpu.render_frame(&scene, &config).unwrap();
    let cpu_img = cpu.render_frame(&scene, &config).unwrap();
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);

    let max_diff = gpu_img
        .pixels()
        .zip(cpu_img.pixels())
        .flat_map(|(g, c)| (0..4).map(move |i| g[i].abs_diff(c[i])))
        .max()
        .unwrap();
    assert!(
        max_diff <= 4,
        "AnimatedStroke GPU differs from CPU by {max_diff}"
    );
}

#[test]
fn gpu_offscreen_blended_image_layers_match_cpu_all_25_modes() {
    use crate::scene::{BlendMode, ImageFit, MaskMode, SceneFilter};

    let Ok(gpu) = WgpuBackend::new().map(|b| b.with_strict_gpu(true)) else {
        println!("GPU backend unavailable; skipping offscreen blended image layer parity test");
        return;
    };
    let cpu = TinySkiaBackend::new();
    let config = FrameConfig::new(64, 48, 0, 30.0);

    // Deterministic synthetic PNG temp file so both CPU and GPU load identical pixels.
    let dir = tempfile::tempdir().unwrap();
    let img_path = dir.path().join("blend_src.png");
    let mut img = RgbaImage::new(32, 32);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let r = ((x * 8) as u8).saturating_add(16);
        let g = ((y * 8) as u8).saturating_add(24);
        let b = (((x + y) * 4) as u8).saturating_add(32);
        let a = if x < 8 && y < 8 {
            0
        } else if x < 16 {
            160
        } else {
            255
        };
        *px = image::Rgba([r, g, b, a]);
    }
    img.save(&img_path).unwrap();
    let path_str = img_path.to_string_lossy().into_owned();

    let modes = [
        BlendMode::Multiply,
        BlendMode::Screen,
        BlendMode::Darken,
        BlendMode::Lighten,
        BlendMode::Overlay,
        BlendMode::HardLight,
        BlendMode::ColorDodge,
        BlendMode::ColorBurn,
        BlendMode::SoftLight,
        BlendMode::Difference,
        BlendMode::Exclusion,
        BlendMode::LinearBurn,
        BlendMode::LinearDodge,
        BlendMode::VividLight,
        BlendMode::LinearLight,
        BlendMode::PinLight,
        BlendMode::HardMix,
        BlendMode::Subtract,
        BlendMode::Divide,
        BlendMode::DarkerColor,
        BlendMode::LighterColor,
        BlendMode::Hue,
        BlendMode::Saturation,
        BlendMode::Color,
        BlendMode::Luminosity,
    ];

    for mode in modes {
        let scene = Scene {
            nodes: vec![
                SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 48.0,
                    fill: Color::rgba(40, 110, 190, 200),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                },
                SceneNode::Rect {
                    x: 32.0,
                    y: 0.0,
                    w: 32.0,
                    h: 48.0,
                    fill: Color::rgba(220, 140, 60, 255),
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                },
                SceneNode::Layer {
                    opacity: 0.85,
                    blend_mode: mode,
                    clip: None,
                    mask: None,
                    mask_mode: MaskMode::Alpha,
                    filters: vec![SceneFilter::Opacity { amount: 0.9 }],
                    shadow: None,
                    children: vec![SceneNode::Image {
                        src: path_str.clone(),
                        x: 12.0,
                        y: 8.0,
                        w: 40.0,
                        h: 32.0,
                        opacity: 1.0,
                        fit: ImageFit::Fill,
                    }],
                },
            ],
        };

        let gpu_img = gpu
            .render_frame(&scene, &config)
            .unwrap_or_else(|e| panic!("strict GPU failed for offscreen {mode:?}: {e}"));
        let cpu_img = cpu.render_frame(&scene, &config).unwrap();
        assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);

        let mean_diff: f64 = gpu_img
            .pixels()
            .zip(cpu_img.pixels())
            .flat_map(|(g, c)| (0..4).map(move |i| f64::from(g[i].abs_diff(c[i]))))
            .sum::<f64>()
            / f64::from(config.width * config.height * 4);
        assert!(
            mean_diff <= 2.5,
            "offscreen blended image {mode:?}: mean_diff={mean_diff:.3} exceeds 2.5"
        );
    }
}

#[test]
fn gpu_opacity_effect_and_blended_effect_layers_match_cpu() {
    use crate::scene::{BlendMode, ImageFit, MaskMode, SceneFilter};

    let Ok(gpu) = WgpuBackend::new().map(|b| b.with_strict_gpu(true)) else {
        println!("GPU backend unavailable; skipping blended effect layer parity test");
        return;
    };
    let cpu = TinySkiaBackend::new();
    let config = FrameConfig::new(64, 48, 0, 30.0);

    let dir = tempfile::tempdir().unwrap();
    let img_path = dir.path().join("tex.png");
    let mut img = RgbaImage::new(24, 24);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = image::Rgba([(x * 10) as u8, (y * 10) as u8, 180, 230]);
    }
    img.save(&img_path).unwrap();
    let path_str = img_path.to_string_lossy().into_owned();

    let backdrop = SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: 64.0,
        h: 48.0,
        fill: Color::rgb(30, 50, 80),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    let rect_child = SceneNode::Rect {
        x: 12.0,
        y: 8.0,
        w: 36.0,
        h: 28.0,
        fill: Color::rgb(230, 150, 50),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 4.0,
    };

    let cases = vec![
        (
            "opacity_before_blur",
            vec![
                backdrop.clone(),
                SceneNode::Layer {
                    opacity: 0.8,
                    blend_mode: BlendMode::Normal,
                    clip: None,
                    mask: None,
                    mask_mode: MaskMode::Alpha,
                    filters: vec![
                        SceneFilter::Opacity { amount: 0.6 },
                        SceneFilter::Blur { sigma: 2.0 },
                    ],
                    shadow: None,
                    children: vec![rect_child.clone()],
                },
            ],
        ),
        (
            "blur_then_opacity_screen",
            vec![
                backdrop.clone(),
                SceneNode::Layer {
                    opacity: 0.9,
                    blend_mode: BlendMode::Screen,
                    clip: None,
                    mask: None,
                    mask_mode: MaskMode::Alpha,
                    filters: vec![
                        SceneFilter::Blur { sigma: 2.0 },
                        SceneFilter::Opacity { amount: 0.7 },
                    ],
                    shadow: None,
                    children: vec![rect_child.clone()],
                },
            ],
        ),
        (
            "opacity_lut3d_multiply",
            vec![
                backdrop.clone(),
                SceneNode::Layer {
                    opacity: 0.85,
                    blend_mode: BlendMode::Multiply,
                    clip: None,
                    mask: None,
                    mask_mode: MaskMode::Alpha,
                    filters: vec![
                        SceneFilter::Opacity { amount: 0.75 },
                        SceneFilter::Lut3D {
                            cube_content: "kodak_portra_400".into(),
                            amount: 1.0,
                            tetrahedral: true,
                        },
                    ],
                    shadow: None,
                    children: vec![rect_child],
                },
            ],
        ),
        (
            "two_overlapping_texture_layers",
            vec![
                backdrop,
                SceneNode::Layer {
                    opacity: 0.65,
                    blend_mode: BlendMode::Normal,
                    clip: None,
                    mask: None,
                    mask_mode: MaskMode::Alpha,
                    filters: Vec::new(),
                    shadow: None,
                    children: vec![
                        SceneNode::Image {
                            src: path_str.clone(),
                            x: 6.0,
                            y: 6.0,
                            w: 28.0,
                            h: 28.0,
                            opacity: 1.0,
                            fit: ImageFit::Fill,
                        },
                        SceneNode::Image {
                            src: path_str.clone(),
                            x: 16.0,
                            y: 12.0,
                            w: 28.0,
                            h: 28.0,
                            opacity: 1.0,
                            fit: ImageFit::Fill,
                        },
                    ],
                },
                SceneNode::Layer {
                    opacity: 0.5,
                    blend_mode: BlendMode::Normal,
                    clip: None,
                    mask: None,
                    mask_mode: MaskMode::Alpha,
                    filters: Vec::new(),
                    shadow: None,
                    children: vec![
                        SceneNode::Image {
                            src: path_str.clone(),
                            x: 24.0,
                            y: 8.0,
                            w: 28.0,
                            h: 28.0,
                            opacity: 1.0,
                            fit: ImageFit::Fill,
                        },
                        SceneNode::Image {
                            src: path_str,
                            x: 32.0,
                            y: 14.0,
                            w: 28.0,
                            h: 28.0,
                            opacity: 1.0,
                            fit: ImageFit::Fill,
                        },
                    ],
                },
            ],
        ),
    ];

    for (label, nodes) in cases {
        let scene = Scene { nodes };
        let gpu_img = gpu
            .render_frame(&scene, &config)
            .unwrap_or_else(|e| panic!("strict GPU failed for {label}: {e}"));
        let cpu_img = cpu.render_frame(&scene, &config).unwrap();
        assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);

        let mean_diff: f64 = gpu_img
            .pixels()
            .zip(cpu_img.pixels())
            .flat_map(|(g, c)| (0..4).map(move |i| f64::from(g[i].abs_diff(c[i]))))
            .sum::<f64>()
            / f64::from(config.width * config.height * 4);
        assert!(
            mean_diff <= 2.5,
            "{label}: mean_diff={mean_diff:.3} exceeds 2.5"
        );
    }
}

#[test]
fn gpu_box_blur_and_chained_filters_match_cpu() {
    use crate::scene::{BlendMode, MaskMode, SceneFilter};

    let Ok(gpu) = WgpuBackend::new().map(|b| b.with_strict_gpu(true)) else {
        println!("GPU backend unavailable; skipping BoxBlur/chained filter parity test");
        return;
    };
    let cpu = TinySkiaBackend::new();
    let config = FrameConfig::new(64, 48, 0, 30.0);

    let backdrop = SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: 64.0,
        h: 48.0,
        fill: Color::rgb(28, 44, 72),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    let box_child = SceneNode::Rect {
        x: 10.0,
        y: 8.0,
        w: 44.0,
        h: 32.0,
        fill: Color::rgb(235, 140, 55),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 4.0,
    };

    let cases = vec![
        (
            "box_blur_r2",
            BlendMode::Normal,
            vec![SceneFilter::BoxBlur { radius: 2.0 }],
        ),
        (
            "box_blur_r7_edge_repeat",
            BlendMode::Normal,
            vec![SceneFilter::BoxBlur { radius: 7.0 }],
        ),
        (
            "blur_then_lut3d",
            BlendMode::Normal,
            vec![
                SceneFilter::Blur { sigma: 2.0 },
                SceneFilter::Lut3D {
                    cube_content: "kodak_portra_400".into(),
                    amount: 1.0,
                    tetrahedral: true,
                },
            ],
        ),
        (
            "opacity_box_blur_lut3d_screen",
            BlendMode::Screen,
            vec![
                SceneFilter::Opacity { amount: 0.7 },
                SceneFilter::BoxBlur { radius: 3.0 },
                SceneFilter::Lut3D {
                    cube_content: "kodak_portra_400".into(),
                    amount: 0.8,
                    tetrahedral: false,
                },
            ],
        ),
    ];

    for (label, blend_mode, filters) in cases {
        let scene = Scene {
            nodes: vec![
                backdrop.clone(),
                SceneNode::Layer {
                    opacity: 0.9,
                    blend_mode,
                    clip: None,
                    mask: None,
                    mask_mode: MaskMode::Alpha,
                    filters,
                    shadow: None,
                    children: vec![box_child.clone()],
                },
            ],
        };
        let gpu_img = gpu
            .render_frame(&scene, &config)
            .unwrap_or_else(|e| panic!("strict GPU failed for {label}: {e}"));
        let cpu_img = cpu.render_frame(&scene, &config).unwrap();
        assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);

        let mean_diff: f64 = gpu_img
            .pixels()
            .zip(cpu_img.pixels())
            .flat_map(|(g, c)| (0..4).map(move |i| f64::from(g[i].abs_diff(c[i]))))
            .sum::<f64>()
            / f64::from(config.width * config.height * 4);
        assert!(
            mean_diff <= 2.5,
            "{label}: mean_diff={mean_diff:.3} exceeds 2.5"
        );
    }
}

#[test]
fn gpu_clipped_and_masked_offscreen_layers_match_cpu() {
    use crate::scene::{BlendMode, ClipRegion, MaskMode, SceneFilter};

    let Ok(gpu) = WgpuBackend::new().map(|b| b.with_strict_gpu(true)) else {
        println!("GPU backend unavailable; skipping clipped/masked offscreen parity test");
        return;
    };
    let cpu = TinySkiaBackend::new();
    let config = FrameConfig::new(64, 48, 0, 30.0);

    let backdrop = SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: 64.0,
        h: 48.0,
        fill: Color::rgb(24, 38, 60),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    let fg = SceneNode::Rect {
        x: 6.0,
        y: 6.0,
        w: 52.0,
        h: 36.0,
        fill: Color::rgb(235, 160, 48),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    let circle_mask = |color: Color| {
        vec![SceneNode::Circle {
            cx: 32.0,
            cy: 24.0,
            r: 16.0,
            fill: color,
            stroke: None,
            stroke_width: 0.0,
        }]
    };

    let cases = vec![
        (
            "clip_rect_blur_multiply",
            BlendMode::Multiply,
            Some(ClipRegion::Rect {
                x: 12.0,
                y: 8.0,
                w: 40.0,
                h: 32.0,
                corner_radius: 6.0,
            }),
            None,
            MaskMode::Alpha,
            vec![SceneFilter::Blur { sigma: 2.0 }],
        ),
        (
            "clip_path_lut3d_overlay",
            BlendMode::Overlay,
            Some(ClipRegion::Path {
                d: "M 8 24 L 32 4 L 56 24 L 32 44 Z".into(),
            }),
            None,
            MaskMode::Alpha,
            vec![SceneFilter::Lut3D {
                cube_content: "kodak_portra_400".into(),
                amount: 1.0,
                tetrahedral: true,
            }],
        ),
        (
            "mask_alpha_screen",
            BlendMode::Screen,
            None,
            Some(circle_mask(Color::rgba(255, 255, 255, 200))),
            MaskMode::Alpha,
            Vec::new(),
        ),
        (
            "mask_alpha_inverted_blur",
            BlendMode::Normal,
            None,
            Some(circle_mask(Color::WHITE)),
            MaskMode::AlphaInverted,
            vec![SceneFilter::Blur { sigma: 1.5 }],
        ),
        (
            "mask_luminance_screen",
            BlendMode::Screen,
            None,
            Some(circle_mask(Color::rgb(200, 120, 60))),
            MaskMode::Luminance,
            Vec::new(),
        ),
        (
            "mask_luminance_inverted_normal",
            BlendMode::Normal,
            None,
            Some(circle_mask(Color::rgb(220, 180, 100))),
            MaskMode::LuminanceInverted,
            Vec::new(),
        ),
        (
            "clip_and_mask_chained_soft_light",
            BlendMode::SoftLight,
            Some(ClipRegion::Rect {
                x: 10.0,
                y: 8.0,
                w: 44.0,
                h: 32.0,
                corner_radius: 4.0,
            }),
            Some(circle_mask(Color::WHITE)),
            MaskMode::AlphaInverted,
            vec![
                SceneFilter::BoxBlur { radius: 2.0 },
                SceneFilter::Lut3D {
                    cube_content: "kodak_portra_400".into(),
                    amount: 0.7,
                    tetrahedral: true,
                },
            ],
        ),
    ];

    for (label, blend_mode, clip, mask, mask_mode, filters) in cases {
        let scene = Scene {
            nodes: vec![
                backdrop.clone(),
                SceneNode::Layer {
                    opacity: 0.85,
                    blend_mode,
                    clip,
                    mask,
                    mask_mode,
                    filters,
                    shadow: None,
                    children: vec![fg.clone()],
                },
            ],
        };
        let gpu_img = gpu
            .render_frame(&scene, &config)
            .unwrap_or_else(|e| panic!("strict GPU failed for {label}: {e}"));
        let cpu_img = cpu.render_frame(&scene, &config).unwrap();
        assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);

        let mean_diff: f64 = gpu_img
            .pixels()
            .zip(cpu_img.pixels())
            .flat_map(|(g, c)| (0..4).map(move |i| f64::from(g[i].abs_diff(c[i]))))
            .sum::<f64>()
            / f64::from(config.width * config.height * 4);
        assert!(
            mean_diff <= 2.5,
            "{label}: mean_diff={mean_diff:.3} exceeds 2.5"
        );
    }
}

#[test]
fn gpu_evenodd_and_boolean_vector_shapes_match_cpu() {
    use rust_motion_doc::{FillRule, Knot, Path, PathOp, Subpath};

    let Ok(gpu) = WgpuBackend::new().map(|b| b.with_strict_gpu(true)) else {
        println!("GPU backend unavailable; skipping VectorShape parity test");
        return;
    };
    let cpu = TinySkiaBackend::new();
    let config = FrameConfig::new(80, 60, 0, 30.0);

    let rect_sp = |x0: f64, y0: f64, x1: f64, y1: f64, op: PathOp| Subpath {
        closed: true,
        op,
        knots: vec![
            Knot::corner(x0, y0),
            Knot::corner(x1, y0),
            Knot::corner(x1, y1),
            Knot::corner(x0, y1),
        ],
    };

    let backdrop = SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: 80.0,
        h: 60.0,
        fill: Color::rgb(20, 28, 42),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };

    let cases = vec![
        (
            "evenodd_concentric_join",
            Path {
                subpaths: vec![
                    rect_sp(10.0, 8.0, 70.0, 52.0, PathOp::Combine),
                    rect_sp(24.0, 18.0, 56.0, 42.0, PathOp::Join),
                ],
                fill_rule: FillRule::EvenOdd,
                inverted: false,
            },
            Some(Color::rgb(240, 120, 60)),
            Some(Color::WHITE),
            2.0,
        ),
        (
            "evenodd_multi_combine",
            Path {
                subpaths: vec![
                    rect_sp(10.0, 8.0, 70.0, 52.0, PathOp::Combine),
                    rect_sp(24.0, 18.0, 56.0, 42.0, PathOp::Combine),
                ],
                fill_rule: FillRule::EvenOdd,
                inverted: false,
            },
            Some(Color::rgb(240, 120, 60)),
            None,
            0.0,
        ),
        (
            "boolean_subtract",
            Path {
                subpaths: vec![
                    rect_sp(10.0, 8.0, 60.0, 48.0, PathOp::Combine),
                    rect_sp(26.0, 18.0, 48.0, 38.0, PathOp::Subtract),
                ],
                fill_rule: FillRule::NonZero,
                inverted: false,
            },
            Some(Color::rgb(70, 200, 150)),
            None,
            0.0,
        ),
        (
            "boolean_intersect",
            Path {
                subpaths: vec![
                    rect_sp(10.0, 8.0, 50.0, 44.0, PathOp::Combine),
                    rect_sp(30.0, 20.0, 70.0, 52.0, PathOp::Intersect),
                ],
                fill_rule: FillRule::NonZero,
                inverted: false,
            },
            Some(Color::rgb(90, 160, 250)),
            Some(Color::rgb(255, 220, 100)),
            1.5,
        ),
        (
            "boolean_exclude",
            Path {
                subpaths: vec![
                    rect_sp(10.0, 8.0, 50.0, 44.0, PathOp::Combine),
                    rect_sp(30.0, 20.0, 70.0, 52.0, PathOp::Exclude),
                ],
                fill_rule: FillRule::NonZero,
                inverted: false,
            },
            Some(Color::rgb(220, 90, 180)),
            None,
            0.0,
        ),
    ];

    for (label, path, fill, stroke_color, stroke_width) in cases {
        let scene = Scene {
            nodes: vec![
                backdrop.clone(),
                SceneNode::VectorShape {
                    path,
                    fill,
                    stroke_color,
                    stroke_width,
                    opacity: 0.9,
                },
            ],
        };
        let gpu_img = gpu
            .render_frame(&scene, &config)
            .unwrap_or_else(|e| panic!("strict GPU failed for {label}: {e}"));
        let cpu_img = cpu.render_frame(&scene, &config).unwrap();
        assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);

        let mean_diff: f64 = gpu_img
            .pixels()
            .zip(cpu_img.pixels())
            .flat_map(|(g, c)| (0..4).map(move |i| f64::from(g[i].abs_diff(c[i]))))
            .sum::<f64>()
            / f64::from(config.width * config.height * 4);
        assert!(
            mean_diff <= 2.5,
            "{label}: mean_diff={mean_diff:.3} exceeds 2.5"
        );
    }
}

#[test]
fn gpu_photo_distort_sharpen_inverted_shape_and_nested_noise_match_cpu() {
    use crate::scene::{BlendMode, MaskMode, SceneFilter, Transform2D};
    use rust_motion_doc::{FillRule, Knot, Path, PathOp, Subpath};

    let Ok(gpu) = WgpuBackend::new().map(|b| b.with_strict_gpu(true)) else {
        println!("GPU backend unavailable; skipping photo/distort/inverted/noise parity test");
        return;
    };
    let cpu = TinySkiaBackend::new();
    let config = FrameConfig::new(64, 48, 0, 30.0);

    let backdrop = SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: 64.0,
        h: 48.0,
        fill: Color::rgb(26, 40, 64),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    let stripes = vec![
        SceneNode::Rect {
            x: 8.0,
            y: 6.0,
            w: 16.0,
            h: 36.0,
            fill: Color::rgb(230, 90, 50),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        },
        SceneNode::Rect {
            x: 24.0,
            y: 6.0,
            w: 16.0,
            h: 36.0,
            fill: Color::rgb(70, 200, 110),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        },
        SceneNode::Rect {
            x: 40.0,
            y: 6.0,
            w: 16.0,
            h: 36.0,
            fill: Color::rgb(80, 130, 235),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        },
    ];

    let filter_cases = vec![
        ("twirl", SceneFilter::Twirl { angle: 45.0 }, 3.5),
        ("pinch", SceneFilter::Pinch { amount: 50.0 }, 3.0),
        ("spherize", SceneFilter::Spherize { amount: 60.0 }, 3.0),
        (
            "ripple",
            SceneFilter::Ripple {
                amount: 40.0,
                size: 10.0,
            },
            3.5,
        ),
        (
            "surface_blur",
            SceneFilter::SurfaceBlur {
                radius: 2.0,
                threshold: 30.0,
            },
            2.5,
        ),
        (
            "unsharp_mask",
            SceneFilter::UnsharpMask {
                amount: 120.0,
                radius: 1.5,
                threshold: 4.0,
            },
            2.5,
        ),
        ("high_pass", SceneFilter::HighPass { radius: 2.0 }, 2.5),
        (
            "smart_sharpen",
            SceneFilter::SmartSharpen {
                amount: 100.0,
                radius: 1.5,
                reduce_noise: 25.0,
            },
            2.5,
        ),
    ];

    for (label, filter, tol) in filter_cases {
        let scene = Scene {
            nodes: vec![
                backdrop.clone(),
                SceneNode::Layer {
                    opacity: 0.9,
                    blend_mode: BlendMode::Normal,
                    clip: None,
                    mask: None,
                    mask_mode: MaskMode::Alpha,
                    filters: vec![filter],
                    shadow: None,
                    children: stripes.clone(),
                },
            ],
        };
        let gpu_img = gpu
            .render_frame(&scene, &config)
            .unwrap_or_else(|e| panic!("strict GPU failed for {label}: {e}"));
        let cpu_img = cpu.render_frame(&scene, &config).unwrap();
        assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
        let mean_diff: f64 = gpu_img
            .pixels()
            .zip(cpu_img.pixels())
            .flat_map(|(g, c)| (0..4).map(move |i| f64::from(g[i].abs_diff(c[i]))))
            .sum::<f64>()
            / f64::from(config.width * config.height * 4);
        assert!(
            mean_diff <= tol,
            "{label}: mean_diff={mean_diff:.3} exceeds {tol}"
        );
    }

    // Inverted VectorShape (with stroke on the non-inverted boundary).
    let inv_scene = Scene {
        nodes: vec![
            backdrop.clone(),
            SceneNode::VectorShape {
                path: Path {
                    subpaths: vec![Subpath {
                        closed: true,
                        op: PathOp::Combine,
                        knots: vec![
                            Knot::corner(16.0, 10.0),
                            Knot::corner(48.0, 10.0),
                            Knot::corner(48.0, 38.0),
                            Knot::corner(16.0, 38.0),
                        ],
                    }],
                    fill_rule: FillRule::NonZero,
                    inverted: true,
                },
                fill: Some(Color::rgb(235, 130, 50)),
                stroke_color: Some(Color::WHITE),
                stroke_width: 2.0,
                opacity: 0.85,
            },
        ],
    };
    let gpu_img = gpu
        .render_frame(&inv_scene, &config)
        .expect("strict GPU failed for inverted_vector_shape");
    let cpu_img = cpu.render_frame(&inv_scene, &config).unwrap();
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
    let mean_diff: f64 = gpu_img
        .pixels()
        .zip(cpu_img.pixels())
        .flat_map(|(g, c)| (0..4).map(move |i| f64::from(g[i].abs_diff(c[i]))))
        .sum::<f64>()
        / f64::from(config.width * config.height * 4);
    assert!(
        mean_diff <= 2.5,
        "inverted_vector_shape: mean_diff={mean_diff:.3} exceeds 2.5"
    );

    // Nested FractalNoise inside Group + Layer (with translation, opacity, and Screen blend).
    let nested_noise = Scene {
        nodes: vec![
            backdrop,
            SceneNode::Layer {
                opacity: 0.8,
                blend_mode: BlendMode::Screen,
                clip: None,
                mask: None,
                mask_mode: MaskMode::Alpha,
                filters: Vec::new(),
                shadow: None,
                children: vec![SceneNode::Group {
                    transform: Transform2D::translate(8.0, 6.0),
                    opacity: 0.75,
                    children: vec![SceneNode::FractalNoise {
                        x: 0.0,
                        y: 0.0,
                        w: 40.0,
                        h: 32.0,
                        noise_type: crate::vfx::FractalNoiseType::Perlin,
                        fractal_type: crate::vfx::FractalType::Basic,
                        contrast: 1.0,
                        brightness: 0.0,
                        complexity: 3,
                        scale_x: 10.0,
                        scale_y: 10.0,
                        evolution: 0.2,
                        seed: 7,
                        opacity: 1.0,
                    }],
                }],
            },
        ],
    };
    let gpu_img = gpu
        .render_frame(&nested_noise, &config)
        .expect("strict GPU failed for nested_fractal_noise");
    let cpu_img = cpu.render_frame(&nested_noise, &config).unwrap();
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
    let mean_diff: f64 = gpu_img
        .pixels()
        .zip(cpu_img.pixels())
        .flat_map(|(g, c)| (0..4).map(move |i| f64::from(g[i].abs_diff(c[i]))))
        .sum::<f64>()
        / f64::from(config.width * config.height * 4);
    assert!(
        mean_diff <= 2.5,
        "nested_fractal_noise: mean_diff={mean_diff:.3} exceeds 2.5"
    );
}

#[test]
fn gpu_vfx_filters_and_complex_nested_noise_match_cpu() {
    use crate::motion_blur::TemporalFilterKernel;
    use crate::scene::{BlendMode, ClipRegion, MaskMode, SceneFilter, Transform2D};
    use crate::vfx::{
        DisplacementChannel, DisplacementWrap, FractalNoiseType, FractalType, GlowBlendMode,
    };

    let Ok(gpu) = WgpuBackend::new().map(|b| b.with_strict_gpu(true)) else {
        println!("GPU backend unavailable; skipping VFX filters parity test");
        return;
    };
    let cpu = TinySkiaBackend::new();
    let config = FrameConfig::new(64, 48, 0, 30.0);

    let bg = SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: 64.0,
        h: 48.0,
        fill: Color::rgb(18, 26, 44),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    let subject = vec![
        SceneNode::Rect {
            x: 10.0,
            y: 8.0,
            w: 44.0,
            h: 32.0,
            fill: Color::rgb(235, 110, 60),
            stroke: Some(Color::rgb(255, 240, 200)),
            stroke_width: 2.0,
            corner_radius: 4.0,
        },
        SceneNode::Circle {
            cx: 32.0,
            cy: 24.0,
            r: 10.0,
            fill: Color::rgb(250, 250, 245),
            stroke: None,
            stroke_width: 0.0,
        },
    ];

    let mut disp_map = vec![0u8; 16 * 16 * 4];
    for y in 0..16u32 {
        for x in 0..16u32 {
            let idx = ((y * 16 + x) * 4) as usize;
            disp_map[idx] = (x * 16) as u8;
            disp_map[idx + 1] = (y * 16) as u8;
            disp_map[idx + 2] = 128;
            disp_map[idx + 3] = 255;
        }
    }

    let filter_cases: Vec<(&str, SceneFilter, f64)> = vec![
        (
            "radial_blur_zoom",
            SceneFilter::RadialBlur {
                amount: 24.0,
                spin: false,
                center_x: 0.5,
                center_y: 0.5,
            },
            2.5,
        ),
        (
            "radial_blur_spin",
            SceneFilter::RadialBlur {
                amount: 18.0,
                spin: true,
                center_x: 0.45,
                center_y: 0.55,
            },
            2.5,
        ),
        (
            "directional_motion_blur_box",
            SceneFilter::DirectionalMotionBlur {
                angle_deg: 25.0,
                length: 10.0,
                samples: 12,
                kernel: TemporalFilterKernel::Box,
            },
            2.5,
        ),
        (
            "directional_motion_blur_gaussian",
            SceneFilter::DirectionalMotionBlur {
                angle_deg: -15.0,
                length: 8.0,
                samples: 10,
                kernel: TemporalFilterKernel::Gaussian,
            },
            2.5,
        ),
        (
            "camera_motion_blur",
            SceneFilter::CameraMotionBlur {
                shutter_angle: 180.0,
                samples: 10,
                shutter_phase: -90.0,
                angle_deg: Some(10.0),
                kernel: TemporalFilterKernel::Triangle,
            },
            2.5,
        ),
        (
            "lens_correction",
            SceneFilter::LensCorrection {
                distortion: [0.18, -0.05, 0.0, 0.02],
                vignette: [-0.25, -0.1, 0.0],
                tca: [0.02, -0.02],
                center: [0.5, 0.5],
            },
            2.5,
        ),
        (
            "displacement_map_procedural",
            SceneFilter::DisplacementMap {
                channel_x: DisplacementChannel::Red,
                channel_y: DisplacementChannel::Green,
                max_horizontal: 6.0,
                max_vertical: 4.0,
                wrap_mode: DisplacementWrap::Clamp,
                map_source: None,
                map_width: 0,
                map_height: 0,
            },
            2.5,
        ),
        (
            "displacement_map_texture_wrap",
            SceneFilter::DisplacementMap {
                channel_x: DisplacementChannel::Red,
                channel_y: DisplacementChannel::Green,
                max_horizontal: 5.0,
                max_vertical: 5.0,
                wrap_mode: DisplacementWrap::Wrap,
                map_source: Some(disp_map),
                map_width: 16,
                map_height: 16,
            },
            2.5,
        ),
        (
            "optical_glow_add",
            SceneFilter::OpticalGlow {
                threshold: 0.4,
                radius: 3.0,
                intensity: 0.9,
                anamorphic_ratio: 1.5,
                tint: Some([255, 200, 140, 255]),
                blend_mode: GlowBlendMode::Add,
            },
            3.5,
        ),
        (
            "optical_glow_screen",
            SceneFilter::OpticalGlow {
                threshold: 0.4,
                radius: 3.0,
                intensity: 0.8,
                anamorphic_ratio: 1.0,
                tint: None,
                blend_mode: GlowBlendMode::Screen,
            },
            3.5,
        ),
        (
            "film_emulation",
            SceneFilter::FilmEmulation {
                grain_amount: 35.0,
                grain_size: 30.0,
                grain_roughness: 50.0,
                grain_seed: 42,
                halation_intensity: 0.8,
                halation_threshold: 0.6,
                halation_radius: 4.0,
                halation_color: [255, 90, 40, 255],
            },
            3.5,
        ),
    ];

    for (name, filter, max_mean_diff) in filter_cases {
        let scene = Scene {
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
        let gpu_img = gpu
            .render_frame(&scene, &config)
            .unwrap_or_else(|e| panic!("strict GPU failed for {name}: {e}"));
        let cpu_img = cpu.render_frame(&scene, &config).unwrap();
        let mean_diff: f64 = gpu_img
            .pixels()
            .zip(cpu_img.pixels())
            .flat_map(|(g, c)| (0..4).map(move |i| f64::from(g[i].abs_diff(c[i]))))
            .sum::<f64>()
            / f64::from(config.width * config.height * 4);
        assert!(
            mean_diff <= max_mean_diff,
            "{name}: mean_diff={mean_diff:.3} exceeds {max_mean_diff}"
        );
    }

    // Complex nested FractalNoise: multi-child, rotated/scaled Group inside a filtered & clipped Layer.
    let complex_noise_scene = Scene {
        nodes: vec![
            bg,
            SceneNode::Layer {
                opacity: 0.9,
                blend_mode: BlendMode::Normal,
                clip: Some(ClipRegion::Rect {
                    x: 4.0,
                    y: 4.0,
                    w: 56.0,
                    h: 40.0,
                    corner_radius: 6.0,
                }),
                mask: None,
                mask_mode: MaskMode::Alpha,
                filters: vec![SceneFilter::Blur { sigma: 1.0 }],
                shadow: None,
                children: vec![
                    SceneNode::Rect {
                        x: 6.0,
                        y: 6.0,
                        w: 52.0,
                        h: 36.0,
                        fill: Color::rgb(60, 100, 160),
                        stroke: None,
                        stroke_width: 0.0,
                        corner_radius: 0.0,
                    },
                    SceneNode::Group {
                        transform: Transform2D {
                            tx: 24.0,
                            ty: 10.0,
                            scale_x: 0.85,
                            scale_y: 0.75,
                            rotate_deg: 22.0,
                        },
                        opacity: 0.8,
                        children: vec![SceneNode::FractalNoise {
                            x: -10.0,
                            y: -6.0,
                            w: 36.0,
                            h: 28.0,
                            noise_type: FractalNoiseType::Perlin,
                            fractal_type: FractalType::Turbulent,
                            contrast: 1.2,
                            brightness: 0.0,
                            complexity: 3,
                            scale_x: 8.0,
                            scale_y: 8.0,
                            evolution: 0.4,
                            seed: 19,
                            opacity: 1.0,
                        }],
                    },
                    SceneNode::Circle {
                        cx: 48.0,
                        cy: 30.0,
                        r: 8.0,
                        fill: Color::rgb(240, 200, 70),
                        stroke: None,
                        stroke_width: 0.0,
                    },
                ],
            },
        ],
    };
    let gpu_img = gpu
        .render_frame(&complex_noise_scene, &config)
        .expect("strict GPU failed for complex_nested_fractal_noise");
    let cpu_img = cpu.render_frame(&complex_noise_scene, &config).unwrap();
    let mean_diff: f64 = gpu_img
        .pixels()
        .zip(cpu_img.pixels())
        .flat_map(|(g, c)| (0..4).map(move |i| f64::from(g[i].abs_diff(c[i]))))
        .sum::<f64>()
        / f64::from(config.width * config.height * 4);
    assert!(
        mean_diff <= 2.5,
        "complex_nested_fractal_noise: mean_diff={mean_diff:.3} exceeds 2.5"
    );
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

// --- Regressions found in review of the GPU lowering ---

/// Renders `scene` on the GPU and compares it with the CPU reference.
fn assert_native_matches_cpu(scene: &Scene, width: u32, height: u32, tolerance: u8) {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping regression test");
        return;
    };
    let cfg = FrameConfig::new(width, height, 0, 30.0);
    let expected = TinySkiaBackend::headless()
        .render_frame(scene, &cfg)
        .unwrap();
    assert!(
        expected.as_raw().iter().any(|&byte| byte != 0),
        "the scene draws nothing, so the comparison would prove nothing"
    );
    let actual = gpu.render_frame(scene, &cfg).unwrap();
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
    assert_eq!(gpu.cpu_island_frames(), 0);
    let (max, differing) = byte_diff(actual.as_raw(), expected.as_raw());
    assert!(
        max <= tolerance,
        "GPU differs from CPU by {max} ({:.2}% of bytes)",
        differing * 100.0
    );
}

fn solid_rect(x: f32, y: f32, w: f32, h: f32, fill: Color) -> SceneNode {
    SceneNode::Rect {
        x,
        y,
        w,
        h,
        fill,
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    }
}

fn plain_layer(
    opacity: f32,
    blend_mode: crate::scene::BlendMode,
    filters: Vec<crate::scene::SceneFilter>,
    children: Vec<SceneNode>,
) -> SceneNode {
    SceneNode::Layer {
        opacity,
        blend_mode,
        clip: None,
        mask: None,
        mask_mode: crate::scene::MaskMode::Alpha,
        filters,
        shadow: None,
        children,
    }
}

fn noise_node(x: f32, y: f32, w: f32, h: f32) -> SceneNode {
    SceneNode::FractalNoise {
        x,
        y,
        w,
        h,
        noise_type: Default::default(),
        fractal_type: Default::default(),
        contrast: 1.0,
        brightness: 0.0,
        complexity: 3,
        scale_x: 12.0,
        scale_y: 12.0,
        evolution: 0.5,
        seed: 9,
        opacity: 1.0,
    }
}

fn one_pixel_image(x: f32, y: f32, side: f32) -> SceneNode {
    SceneNode::Image {
        src: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=".into(),
        x,
        y,
        w: side,
        h: side,
        fit: ImageFit::Fill,
        opacity: 1.0,
    }
}

#[test]
fn gpu_overlapping_opposite_wound_subpaths_match_cpu() {
    use rust_motion_doc::{Path, Subpath};
    let clockwise = Subpath::polygon(&[(8.0, 8.0), (40.0, 8.0), (40.0, 40.0), (8.0, 40.0)]);
    let counter = Subpath::polygon(&[(24.0, 24.0), (24.0, 56.0), (56.0, 56.0), (56.0, 24.0)]);
    let scene = Scene {
        nodes: vec![SceneNode::VectorShape {
            path: Path::new(vec![clockwise, counter]),
            fill: Some(Color::rgb(230, 90, 60)),
            stroke_color: None,
            stroke_width: 0.0,
            opacity: 1.0,
        }],
    };
    assert_native_matches_cpu(&scene, 64, 64, 2);
}

#[test]
fn gpu_noise_with_overlapping_translucent_layer_renders() {
    let scene = Scene {
        nodes: vec![
            noise_node(0.0, 0.0, 64.0, 64.0),
            plain_layer(
                0.5,
                crate::scene::BlendMode::Normal,
                Vec::new(),
                vec![
                    one_pixel_image(8.0, 8.0, 32.0),
                    one_pixel_image(24.0, 24.0, 32.0),
                ],
            ),
        ],
    };
    assert_native_matches_cpu(&scene, 64, 64, 2);
}

#[test]
fn gpu_noise_as_track_matte_renders() {
    let scene = Scene {
        nodes: vec![SceneNode::TrackMatte {
            target: Box::new(solid_rect(8.0, 8.0, 48.0, 48.0, Color::rgb(230, 90, 60))),
            matte: Box::new(noise_node(0.0, 0.0, 64.0, 64.0)),
            mode: crate::scene::TrackMatteMode::Luma,
        }],
    };
    assert_native_matches_cpu(&scene, 64, 64, 2);
}

#[test]
fn gpu_noise_as_layer_mask_renders() {
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: Some(vec![noise_node(0.0, 0.0, 64.0, 64.0)]),
            mask_mode: crate::scene::MaskMode::Luminance,
            filters: Vec::new(),
            shadow: None,
            children: vec![solid_rect(8.0, 8.0, 48.0, 48.0, Color::rgb(230, 90, 60))],
        }],
    };
    assert_native_matches_cpu(&scene, 64, 64, 2);
}

#[test]
fn gpu_blend_layer_after_blur_layer_blends_with_the_content_below() {
    let scene = Scene {
        nodes: vec![
            solid_rect(0.0, 0.0, 64.0, 64.0, Color::rgb(200, 180, 160)),
            plain_layer(
                1.0,
                crate::scene::BlendMode::Normal,
                vec![crate::scene::SceneFilter::Blur { sigma: 2.0 }],
                vec![solid_rect(4.0, 4.0, 20.0, 20.0, Color::rgb(20, 200, 90))],
            ),
            plain_layer(
                1.0,
                crate::scene::BlendMode::Multiply,
                Vec::new(),
                vec![solid_rect(20.0, 20.0, 32.0, 32.0, Color::rgb(220, 60, 60))],
            ),
        ],
    };
    assert_native_matches_cpu(&scene, 64, 64, 2);
}

#[test]
fn gpu_blend_layer_after_noise_blends_with_the_content_below() {
    let scene = Scene {
        nodes: vec![
            solid_rect(0.0, 0.0, 64.0, 64.0, Color::rgb(200, 180, 160)),
            noise_node(4.0, 4.0, 24.0, 24.0),
            plain_layer(
                1.0,
                crate::scene::BlendMode::Multiply,
                Vec::new(),
                vec![solid_rect(20.0, 20.0, 32.0, 32.0, Color::rgb(220, 60, 60))],
            ),
        ],
    };
    assert_native_matches_cpu(&scene, 64, 64, 2);
}

#[test]
fn gpu_blended_cpu_island_blends_with_the_content_below() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping blended island test");
        return;
    };
    let mut blended = cpu_only_layer(16.0, 16.0, 32.0, Color::rgb(220, 60, 60));
    if let SceneNode::Layer { blend_mode, .. } = &mut blended {
        *blend_mode = crate::scene::BlendMode::Multiply;
    }
    let scene = Scene {
        nodes: vec![
            solid_rect(0.0, 0.0, 64.0, 64.0, Color::rgb(200, 180, 160)),
            blended,
        ],
    };
    let cfg = FrameConfig::new(64, 64, 0, 30.0);
    let expected = TinySkiaBackend::headless()
        .render_frame(&scene, &cfg)
        .unwrap();
    let actual = gpu.render_frame(&scene, &cfg).unwrap();
    let (max, _) = byte_diff(actual.as_raw(), expected.as_raw());
    assert!(
        max <= 2,
        "blended island differs from the CPU reference by {max}"
    );
}

#[test]
fn gpu_inverted_vector_shape_accepts_opacity_above_one() {
    use rust_motion_doc::{Path, Subpath};
    let mut path = Path::new(vec![Subpath::polygon(&[
        (16.0, 16.0),
        (48.0, 16.0),
        (48.0, 48.0),
        (16.0, 48.0),
    ])]);
    path.inverted = true;
    let scene = Scene {
        nodes: vec![SceneNode::VectorShape {
            path,
            fill: Some(Color::rgb(60, 160, 240)),
            stroke_color: None,
            stroke_width: 0.0,
            opacity: 1.5,
        }],
    };
    assert_native_matches_cpu(&scene, 64, 64, 2);
}

#[test]
fn gpu_sharp_vector_stroke_corners_match_cpu() {
    use rust_motion_doc::{Path, Subpath};
    // A 20 degree corner has a miter ratio of 5.8, above tiny-skia's default 4.
    let scene = Scene {
        nodes: vec![SceneNode::VectorShape {
            path: Path::new(vec![Subpath::polygon(&[
                (24.0, 32.0),
                (80.0, 22.0),
                (80.0, 42.0),
            ])]),
            fill: None,
            stroke_color: Some(Color::rgb(255, 220, 80)),
            stroke_width: 6.0,
            opacity: 1.0,
        }],
    };
    assert_native_matches_cpu(&scene, 96, 64, 64);
}

#[test]
fn gpu_boolean_path_far_outside_the_canvas_is_clipped() {
    use rust_motion_doc::{Path, PathOp, Subpath};
    let huge = 100_000.0;
    let outer = Subpath::polygon(&[(-huge, -huge), (huge, -huge), (huge, huge), (-huge, huge)]);
    let mut hole = Subpath::polygon(&[(16.0, 16.0), (48.0, 16.0), (48.0, 48.0), (16.0, 48.0)]);
    hole.op = PathOp::Subtract;
    let scene = Scene {
        nodes: vec![SceneNode::VectorShape {
            path: Path::new(vec![outer, hole]),
            fill: Some(Color::rgb(90, 160, 250)),
            stroke_color: None,
            stroke_width: 0.0,
            opacity: 1.0,
        }],
    };
    assert_native_matches_cpu(&scene, 64, 64, 2);
}

#[test]
fn gpu_mirrored_group_with_noise_matches_cpu() {
    // Group transforms scale first, then translate.
    for (scale_x, scale_y, tx, ty) in [(-1.0, 1.0, 64.0, 0.0), (1.0, -1.0, 0.0, 64.0)] {
        let scene = Scene {
            nodes: vec![SceneNode::Group {
                transform: crate::scene::Transform2D {
                    tx,
                    ty,
                    scale_x,
                    scale_y,
                    rotate_deg: 0.0,
                },
                opacity: 1.0,
                children: vec![
                    noise_node(32.0, 32.0, 24.0, 24.0),
                    solid_rect(4.0, 8.0, 24.0, 12.0, Color::rgb(240, 160, 40)),
                ],
            }],
        };
        assert_native_matches_cpu(&scene, 64, 64, 2);
    }
}

#[test]
fn gpu_nested_groups_with_noise_match_cpu() {
    use crate::scene::Transform2D;
    // The inner move is scaled by the outer group, so the two orders place the noise apart.
    let scene = Scene {
        nodes: vec![SceneNode::Group {
            transform: Transform2D::translate(8.0, 8.0).with_scale_uniform(2.0),
            opacity: 1.0,
            children: vec![SceneNode::Group {
                transform: Transform2D::translate(10.0, 0.0),
                opacity: 1.0,
                children: vec![noise_node(0.0, 0.0, 16.0, 16.0)],
            }],
        }],
    };
    assert_native_matches_cpu(&scene, 64, 64, 2);
}

#[test]
fn gpu_translucent_group_with_noise_applies_opacity_per_child() {
    let scene = Scene {
        nodes: vec![SceneNode::Group {
            transform: crate::scene::Transform2D::default(),
            opacity: 0.5,
            children: vec![
                solid_rect(8.0, 8.0, 40.0, 40.0, Color::rgb(240, 60, 60)),
                noise_node(24.0, 24.0, 32.0, 32.0),
            ],
        }],
    };
    assert_native_matches_cpu(&scene, 64, 64, 2);
}

#[test]
fn gpu_ripple_sizes_match_cpu() {
    for size in [4.0, 5.0, 14.0, 15.0, 16.0, 19.0, 20.0, 40.0] {
        let scene = Scene {
            nodes: vec![plain_layer(
                1.0,
                crate::scene::BlendMode::Normal,
                vec![crate::scene::SceneFilter::Ripple {
                    amount: 100.0,
                    size,
                }],
                vec![solid_rect(16.0, 16.0, 32.0, 32.0, Color::rgb(230, 200, 90))],
            )],
        };
        assert_native_matches_cpu(&scene, 64, 64, 3);
    }
}

#[test]
fn gpu_opacity_filter_keeps_its_place_in_the_filter_chain() {
    let scene = Scene {
        nodes: vec![plain_layer(
            1.0,
            crate::scene::BlendMode::Normal,
            vec![
                crate::scene::SceneFilter::Opacity { amount: 0.5 },
                crate::scene::SceneFilter::OpticalGlow {
                    threshold: 0.6,
                    radius: 3.0,
                    intensity: 0.9,
                    anamorphic_ratio: 1.0,
                    tint: None,
                    blend_mode: crate::vfx::GlowBlendMode::Add,
                },
            ],
            vec![solid_rect(16.0, 16.0, 32.0, 32.0, Color::WHITE)],
        )],
    };
    assert_native_matches_cpu(&scene, 64, 64, 3);
}

#[test]
fn gpu_film_grain_keeps_seeds_above_f32_precision() {
    let scene = Scene {
        nodes: vec![plain_layer(
            1.0,
            crate::scene::BlendMode::Normal,
            vec![crate::scene::SceneFilter::FilmEmulation {
                grain_amount: 80.0,
                grain_size: 20.0,
                grain_roughness: 50.0,
                grain_seed: 16_777_217,
                halation_intensity: 0.0,
                halation_threshold: 0.8,
                halation_radius: 2.0,
                halation_color: [255, 90, 40, 255],
            }],
            vec![solid_rect(0.0, 0.0, 64.0, 64.0, Color::rgb(128, 128, 128))],
        )],
    };
    assert_native_matches_cpu(&scene, 64, 64, 3);
}

// --- Colour filters in compute chains ---

/// Opaque and translucent content, so filters see more than one alpha value.
fn colour_filter_content() -> Vec<SceneNode> {
    vec![
        SceneNode::LinearGradient {
            x: 4.0,
            y: 4.0,
            w: 56.0,
            h: 56.0,
            angle_deg: 30.0,
            stops: vec![
                GradientStop {
                    position: 0.0,
                    color: Color::rgb(240, 40, 30),
                },
                GradientStop {
                    position: 0.5,
                    color: Color::rgb(30, 220, 60),
                },
                GradientStop {
                    position: 1.0,
                    color: Color::rgb(40, 60, 230),
                },
            ],
        },
        solid_rect(16.0, 16.0, 32.0, 32.0, Color::rgba(200, 180, 90, 128)),
    ]
}

fn flat_filter_content() -> Vec<SceneNode> {
    vec![
        solid_rect(4.0, 4.0, 30.0, 56.0, Color::rgb(240, 40, 30)),
        solid_rect(34.0, 4.0, 26.0, 56.0, Color::rgb(30, 220, 60)),
        solid_rect(16.0, 16.0, 32.0, 32.0, Color::rgba(200, 180, 90, 128)),
    ]
}

fn colour_filter_cases() -> Vec<(&'static str, crate::scene::SceneFilter)> {
    use crate::scene::SceneFilter as F;
    use rust_motion_color::adjust::Adjustment;
    vec![
        ("brightness", F::Brightness { amount: 1.4 }),
        ("grayscale", F::Grayscale { amount: 0.8 }),
        ("contrast", F::Contrast { factor: 1.5 }),
        ("saturation", F::Saturation { factor: 0.4 }),
        ("hue_rotate", F::HueRotate { degrees: 137.0 }),
        ("invert", F::Invert { amount: 0.75 }),
        (
            "tint",
            F::Tint {
                color: [255, 120, 0, 200],
                amount: 0.6,
            },
        ),
        (
            "duotone",
            F::Duotone {
                primary: [20, 10, 80, 255],
                secondary: [250, 220, 140, 255],
            },
        ),
        (
            "color_grading",
            F::ColorGrading {
                contrast: 1.2,
                saturation: 0.7,
                gamma: 1.8,
                tint: Some([255, 200, 120, 60]),
            },
        ),
        (
            "vignette",
            F::Vignette {
                offset: 0.3,
                darkness: 0.8,
                roundness: 0.6,
            },
        ),
        (
            "color_key",
            F::ColorKey {
                key_color: [30, 220, 60, 255],
                similarity: 0.3,
                smoothness: 0.15,
                spill_suppression: 0.5,
            },
        ),
        (
            "curves",
            F::Curves {
                master: vec![[0.0, 0.0], [0.25, 0.4], [0.75, 0.6], [1.0, 1.0]],
                red: vec![[0.0, 0.1], [1.0, 0.9]],
                green: Vec::new(),
                blue: vec![[0.0, 0.0], [0.5, 0.8], [1.0, 1.0]],
            },
        ),
        (
            "levels",
            F::Levels {
                in_black: 0.1,
                in_white: 0.85,
                gamma: 1.6,
                out_black: 0.05,
                out_white: 0.95,
            },
        ),
        (
            "exposure",
            F::Adjustment(Box::new(Adjustment::Exposure {
                exposure: 0.8,
                offset: 0.02,
                gamma: 1.2,
            })),
        ),
        (
            "posterize",
            F::Adjustment(Box::new(Adjustment::Posterize { levels: 5 })),
        ),
        (
            "brightness_contrast",
            F::Adjustment(Box::new(Adjustment::BrightnessContrast {
                brightness: 25.0,
                contrast: 40.0,
                legacy: false,
            })),
        ),
    ]
}

/// Renders every case and reports all the ones that are wrong at once.
fn assert_cases_native(chain_prefix: &[crate::scene::SceneFilter]) {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping colour filter test");
        return;
    };
    let cpu = TinySkiaBackend::headless();
    let cfg = FrameConfig::new(64, 64, 0, 30.0);
    let mut failures = Vec::new();
    for (name, filter) in colour_filter_cases() {
        let mut filters = chain_prefix.to_vec();
        filters.push(filter);
        let scene = Scene {
            nodes: vec![
                solid_rect(0.0, 0.0, 64.0, 64.0, Color::rgb(30, 30, 40)),
                plain_layer(
                    1.0,
                    crate::scene::BlendMode::Normal,
                    filters,
                    // The backends draw the gradient within one level of each
                    // other. A threshold, or the slope of Levels near its black
                    // point, amplifies that difference, so these filter solid
                    // shapes, which both draw alike.
                    match name {
                        "posterize" | "color_key" => flat_filter_content(),
                        "levels" => super::coverage_tests::colour_tiles(),
                        _ => colour_filter_content(),
                    },
                ),
            ],
        };
        let expected = cpu.render_frame(&scene, &cfg).unwrap();
        let (islands, fallbacks) = (
            gpu.cpu_island_frames(),
            gpu.render_stats().cpu_fallback_frames,
        );
        match gpu.render_frame(&scene, &cfg) {
            Ok(actual) => {
                let (max, _) = byte_diff(actual.as_raw(), expected.as_raw());
                if gpu.cpu_island_frames() != islands
                    || gpu.render_stats().cpu_fallback_frames != fallbacks
                {
                    failures.push(format!("{name}: rendered on the CPU"));
                } else if max > 2 {
                    failures.push(format!("{name}: differs by {max}"));
                }
            }
            Err(error) => failures.push(format!("{name}: {error}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn gpu_colour_filters_render_natively() {
    assert_cases_native(&[]);
}

#[test]
fn gpu_colour_filters_after_a_blur_render_natively() {
    assert_cases_native(&[crate::scene::SceneFilter::Blur { sigma: 1.5 }]);
}

/// A backend, or `None` on a machine without an adapter, unless
/// `RUST_MOTION_REQUIRE_GPU` says there has to be one.
fn backend_or_skip(test: &str) -> Option<WgpuBackend> {
    match WgpuBackend::new() {
        Ok(backend) => Some(backend),
        Err(error) => {
            assert!(
                !std::env::var("RUST_MOTION_REQUIRE_GPU").is_ok_and(|v| !v.is_empty() && v != "0"),
                "{test}: RUST_MOTION_REQUIRE_GPU is set but no GPU adapter works: {error}"
            );
            println!("{test}: skipped, no GPU adapter ({error})");
            None
        }
    }
}

#[test]
fn non_text_gpu_frame_skips_text_atlas_upload() {
    let Some(gpu) = backend_or_skip("non_text_gpu_frame_skips_text_atlas_upload") else {
        return;
    };
    let cfg = FrameConfig::new(128, 128, 0, 30.0);
    let rect_scene = Scene {
        nodes: vec![SceneNode::Rect {
            x: 8.0,
            y: 8.0,
            w: 64.0,
            h: 64.0,
            fill: Color::rgb(255, 80, 40),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 4.0,
        }],
    };
    gpu.render_frame(&rect_scene, &cfg).expect("rect frame");
    assert_eq!(gpu.text_atlas_upload_bytes(), 0);
    assert_eq!(gpu.text_atlas_cache_misses(), 0);

    let text_scene = Scene {
        nodes: vec![SceneNode::Text {
            x: 8.0,
            y: 40.0,
            content: "Hi".into(),
            font_size: 24.0,
            color: Color::WHITE,
            font_weight: 400,
            font_sources: Vec::new(),
        }],
    };
    gpu.render_frame(&text_scene, &cfg).expect("text frame");
    assert!(gpu.text_atlas_upload_bytes() > 0);
}

#[test]
fn wgpu_backend_shares_image_cache_with_fallback() {
    let Some(gpu) = backend_or_skip("wgpu_backend_shares_image_cache_with_fallback") else {
        return;
    };
    assert!(Arc::ptr_eq(&gpu.image_cache, &gpu.fallback.image_cache()));
    let resized = gpu.with_image_cache_bytes(1024 * 1024);
    assert!(Arc::ptr_eq(
        &resized.image_cache,
        &resized.fallback.image_cache()
    ));
}

#[test]
fn offscreen_layer_direct_resolve_skips_slot_resolve_texture() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping direct resolve test");
        return;
    };
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 0.9,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![crate::scene::SceneFilter::Blur { sigma: 3.0 }],
            shadow: None,
            children: vec![SceneNode::Rect {
                x: 16.0,
                y: 16.0,
                w: 96.0,
                h: 64.0,
                fill: Color::rgb(240, 160, 40),
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 4.0,
            }],
        }],
    };
    let cfg = FrameConfig::new(128, 96, 0, 30.0);
    gpu.render_frame(&scene, &cfg).expect("blur layer frame");
    let pool = gpu.layer_resources.lock().unwrap();
    if let Some(slot) = pool.get(&(128, 96)) {
        assert!(
            slot.lock().unwrap().existing_resolve().is_none(),
            "direct resolve into DAG surface must not allocate slot.resolve"
        );
    }
}

#[test]
fn rows_pass_matches_cpu_for_sharpen_blur_and_mosaic() {
    use rust_motion_algo::{BlurQuality, FilterParams, SmartBlurMode};
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping rows precision test");
        return;
    };
    let cpu = TinySkiaBackend::headless();
    let cfg = FrameConfig::new(128, 96, 0, 30.0);
    let cases: Vec<(&str, FilterParams)> = vec![
        ("gaussian_blur", FilterParams::GaussianBlur { radius: 4.5 }),
        ("mosaic", FilterParams::Mosaic { cell_size: 7.0 }),
        ("high_pass", FilterParams::HighPass { radius: 3.0 }),
        (
            "unsharp_mask_120_no_threshold",
            FilterParams::UnsharpMask {
                amount: 120.0,
                radius: 2.5,
                threshold: 0.0,
            },
        ),
        (
            "unsharp_mask_120_threshold",
            FilterParams::UnsharpMask {
                amount: 120.0,
                radius: 2.5,
                threshold: 4.0,
            },
        ),
        (
            "smart_sharpen_100",
            FilterParams::SmartSharpen {
                amount: 100.0,
                radius: 2.0,
                reduce_noise: 0.3,
            },
        ),
        (
            "smart_blur_normal",
            FilterParams::SmartBlur {
                radius: 3.0,
                threshold: 20.0,
                quality: BlurQuality::Low,
                mode: SmartBlurMode::Normal,
            },
        ),
    ];
    let mut failures = Vec::new();
    for (name, params) in cases {
        let scene = Scene {
            nodes: vec![plain_layer(
                1.0,
                crate::scene::BlendMode::Normal,
                vec![crate::scene::SceneFilter::PhotoFilter(Box::new(params))],
                // Both backends draw the tiles alike, so the difference is that
                // of the passes. A gradient differs by a level before the
                // filter, which sharpening doubles or triples.
                super::coverage_tests::colour_tiles(),
            )],
        };
        let expected = cpu.render_frame(&scene, &cfg).unwrap();
        let actual = gpu.render_frame(&scene, &cfg).unwrap();
        let (max, share) = byte_diff(actual.as_raw(), expected.as_raw());
        eprintln!("rows precision {name}: max={max} share={share:.4}");
        if max > 1 {
            failures.push(format!("{name}: max byte diff {max}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ---------------------------------------------------------------------------
// Native Scene3D passes
// ---------------------------------------------------------------------------

/// A spinning cube over a floor, lit by `lights`, in the viewport `[x, y, w, h]`.
fn cube_viewport(
    [x, y, w, h]: [f32; 4],
    lights: &[crate::scene3d::Scene3DLight],
    spin: f32,
) -> SceneNode {
    use crate::mesh3d::Vec3;
    use crate::scene3d::{
        Geometry3D, Material3D, Node3D, Scene3D, Scene3DCamera, Scene3DLight, Transform3D,
    };
    let mut content = Scene3D::new().with_camera(Scene3DCamera::perspective(
        Vec3::new(0.0, 120.0, 260.0),
        Vec3::new(0.0, 0.0, 0.0),
        40.0,
    ));
    content.add_light(Scene3DLight::ambient(Color::WHITE, 0.3));
    for light in lights {
        content.add_light(*light);
    }
    content.add_node(Node3D::new(
        Geometry3D::Plane {
            width: 240.0,
            height: 200.0,
            subdivisions: 1,
        },
        Material3D::pbr(Color::rgb(200, 200, 190), 0.0, 0.8),
    ));
    let mut transform = Transform3D::from_euler(0.3, spin, 0.0);
    transform.translation = Vec3::new(0.0, 45.0, 0.0);
    content.add_node(
        Node3D::new(
            Geometry3D::Cube { size: 55.0 },
            Material3D::pbr(Color::rgb(65, 195, 240), 0.3, 0.4),
        )
        .with_transform(transform),
    );
    SceneNode::Scene3D {
        x,
        y,
        w,
        h,
        scene: Box::new(content),
        opacity: 1.0,
    }
}

/// Lights that cast shadows: one directional light, or with `point` also a point light,
/// which needs seven shadow views of the smaller size instead of one of the larger.
fn casting_lights(point: bool) -> Vec<crate::scene3d::Scene3DLight> {
    use crate::mesh3d::Vec3;
    use crate::scene3d::Scene3DLight;
    let mut lights = vec![Scene3DLight::directional(
        Vec3::new(-0.4, -0.8, -0.3),
        Color::WHITE,
        0.9,
    )];
    if point {
        lights.push(Scene3DLight::point(
            Vec3::new(60.0, 140.0, 40.0),
            Color::rgb(255, 190, 120),
            1.2,
            600.0,
        ));
    }
    for light in &mut lights {
        light.casts_shadows = true;
    }
    lights
}

fn backdrop_rect(size: f32) -> SceneNode {
    SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: size,
        h: size,
        fill: Color::rgb(15, 22, 38),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    }
}

#[test]
fn scene3d_plans_draw_natively_on_the_general_path() {
    use crate::render_ir::{PassOp, RenderExecutor};
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping native Scene3D plan test");
        return;
    };
    let lights = casting_lights(false);
    let viewport = |rect| cube_viewport(rect, &lights, 0.5);
    let cases = [
        ("alone", vec![viewport([0.0, 0.0, 128.0, 128.0])], 1),
        (
            "over content",
            vec![backdrop_rect(128.0), viewport([16.0, 8.0, 96.0, 96.0])],
            1,
        ),
        (
            "in a translucent group",
            vec![
                backdrop_rect(128.0),
                SceneNode::Group {
                    transform: crate::scene::Transform2D::translate(10.0, 4.0),
                    opacity: 0.5,
                    children: vec![backdrop_rect(40.0), viewport([8.0, 8.0, 80.0, 60.0])],
                },
            ],
            1,
        ),
        (
            "two, partly off the canvas",
            vec![
                viewport([-30.0, -20.0, 100.0, 90.0]),
                viewport([80.0, 90.0, 100.0, 90.0]),
            ],
            2,
        ),
    ];
    let cfg = FrameConfig::new(128, 128, 0, 30.0);
    for (label, nodes, viewports) in cases {
        let plan = gpu.compile_render_plan(&Scene { nodes }, &cfg).unwrap();
        let ops = |matching: fn(&PassOp) -> bool| {
            plan.pass_order
                .iter()
                .filter_map(|pid| plan.graph.pass(*pid))
                .filter(|pass| matching(&pass.op))
                .count()
        };
        assert_eq!(
            ops(|op| matches!(op, PassOp::CpuIsland { .. })),
            0,
            "{label}"
        );
        assert_eq!(
            ops(|op| matches!(op, PassOp::Scene3D { .. })),
            viewports,
            "{label}"
        );
        assert!(executor::plan_uses_general_dag(&plan), "{label}");
        let (_, report) = gpu.execute_plan(&plan, &cfg).unwrap();
        assert_eq!(report.cpu_island_passes, 0, "{label}");
    }
    assert_eq!(gpu.cpu_island_frames(), 0);
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);

    // A viewport entirely off the canvas draws nothing and needs no 3D pass.
    let nodes = vec![backdrop_rect(128.0), viewport([200.0, 0.0, 50.0, 50.0])];
    let plan = gpu.compile_render_plan(&Scene { nodes }, &cfg).unwrap();
    assert!(!executor::plan_uses_general_dag(&plan));
    let (image, _) = gpu.execute_plan(&plan, &cfg).unwrap();
    assert_eq!(image.get_pixel(64, 64).0, [15, 22, 38, 255]);
}

/// A scene with both a shader and a 3D viewport used to fail for lack of `raster_extended`.
#[test]
fn shader_scenes_draw_3d_viewports() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping shader and Scene3D test");
        return;
    };
    let cfg = FrameConfig::new(128, 128, 0, 30.0);
    let lights = casting_lights(false);
    let content = vec![
        backdrop_rect(128.0),
        cube_viewport([16.0, 8.0, 80.0, 80.0], &lights, 0.5),
    ];
    let without = gpu
        .render_frame(
            &Scene {
                nodes: content.clone(),
            },
            &cfg,
        )
        .unwrap();
    let mut nodes = content;
    nodes.push(SceneNode::Shader {
        x: 96.0,
        y: 96.0,
        w: 32.0,
        h: 32.0,
        source: "return vec4<f32>(1.0, 0.0, 0.0, 1.0);".into(),
        time: 0.0,
        params: [0.0; 4],
        opacity: 1.0,
    });
    let with = gpu.render_frame(&Scene { nodes }, &cfg).unwrap();
    // The viewport is drawn as without the shader, which covers its own corner.
    for (x, y, pixel) in with.enumerate_pixels() {
        if x < 96 || y < 96 {
            let expected = without.get_pixel(x, y);
            let close = pixel
                .0
                .iter()
                .zip(expected.0)
                .all(|(a, b)| a.abs_diff(b) <= 1);
            assert!(close, "({x}, {y}): {pixel:?} and {expected:?}");
        }
    }
    assert_eq!(with.get_pixel(112, 112).0, [255, 0, 0, 255]);
}

#[test]
fn stream_reads_back_native_3d_frames_in_order() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping native Scene3D stream test");
        return;
    };
    let Ok(reference) = WgpuBackend::new() else {
        return;
    };
    let lights = casting_lights(false);
    // Deferred 3D frames, one whose crop changes size every time, interleaved with
    // ring and other multi-pass frames.
    let scene_for = |frame: u32| match frame % 4 {
        0 => Scene {
            nodes: vec![
                backdrop_rect(64.0),
                cube_viewport([4.0, 4.0, 56.0, 56.0], &lights, frame as f32 * 0.3),
            ],
        },
        1 => Scene {
            nodes: vec![cube_viewport(
                [-20.0 - frame as f32, 8.0, 64.0, 48.0],
                &lights,
                frame as f32 * 0.3,
            )],
        },
        2 => plain_rect_scene(frame),
        _ => blur_layer_scene(frame),
    };
    let total = 16;
    let mut frames: Vec<(u32, Vec<u8>)> = Vec::new();
    gpu.render_stream(
        total,
        &|f| Ok(scene_for(f)),
        &|f| FrameConfig::new(64, 64, f, 30.0),
        &mut |f, rgba: &[u8]| {
            frames.push((f, rgba.to_vec()));
            Ok(())
        },
    )
    .unwrap();

    assert_eq!(
        frames.iter().map(|(f, _)| *f).collect::<Vec<_>>(),
        (0..total).collect::<Vec<_>>()
    );
    for (f, streamed) in &frames {
        let expected = reference
            .render_frame(&scene_for(*f), &FrameConfig::new(64, 64, *f, 30.0))
            .unwrap();
        assert_eq!(
            streamed,
            expected.as_raw(),
            "frame {f} differs from render_frame"
        );
    }
    assert_eq!(gpu.cpu_island_frames(), 0);
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

#[test]
fn pooled_3d_targets_do_not_leak_earlier_frames() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping pooled Scene3D target test");
        return;
    };
    let one = casting_lights(false);
    let seven = casting_lights(true);
    let cfg = FrameConfig::new(96, 96, 0, 30.0);
    // Shadow maps of both sizes, growing and reusing layers, and viewports whose sizes
    // come back, each rendered against a backend that drew nothing before.
    for (lights, rect, spin) in [
        (&one, [0.0, 0.0, 96.0, 96.0], 0.2),
        (&seven, [0.0, 0.0, 96.0, 96.0], 1.1),
        (&seven, [8.0, 8.0, 64.0, 64.0], 0.7),
        (&one, [0.0, 0.0, 96.0, 96.0], 1.9),
        (&seven, [0.0, 0.0, 96.0, 96.0], 2.3),
    ] {
        let scene = Scene {
            nodes: vec![cube_viewport(rect, lights, spin)],
        };
        let pooled = gpu.render_frame(&scene, &cfg).unwrap();
        let fresh = WgpuBackend::new()
            .unwrap()
            .render_frame(&scene, &cfg)
            .unwrap();
        assert_eq!(pooled.as_raw(), fresh.as_raw(), "{rect:?} spin {spin}");
    }
}

/// The CPU frame of `scene` must be within the conformance suite's `SCENE_3D` tolerance of
/// `frame`: a mean channel difference of 0.5, and at most 1% of pixels more than 8 apart.
fn assert_scene3d_close(label: &str, frame: &[u8], scene: &Scene, cfg: &FrameConfig) {
    let expected = TinySkiaBackend::headless()
        .render_frame(scene, cfg)
        .expect("CPU frame");
    assert_eq!(frame.len(), expected.as_raw().len(), "{label}: frame size");
    let (mut sum, mut outliers) = (0u64, 0usize);
    for (a, b) in frame.chunks_exact(4).zip(expected.as_raw().chunks_exact(4)) {
        let apart = [0, 1, 2, 3].map(|i| a[i].abs_diff(b[i]));
        sum += apart.iter().map(|d| u64::from(*d)).sum::<u64>();
        outliers += usize::from(apart.iter().any(|d| *d > 8));
    }
    let mean = sum as f64 / frame.len() as f64;
    let share = outliers as f64 / (frame.len() / 4) as f64;
    assert!(
        mean <= 0.5 && share <= 0.01,
        "{label}: mean difference {mean:.3}, {share:.4} of the pixels more than 8 apart"
    );
}

fn faded_layer(children: Vec<SceneNode>) -> SceneNode {
    SceneNode::Layer {
        opacity: 0.5,
        blend_mode: crate::scene::BlendMode::Normal,
        clip: None,
        mask: None,
        mask_mode: Default::default(),
        filters: Vec::new(),
        shadow: None,
        children,
    }
}

#[test]
fn strict_gpu_stream_draws_3d_viewports_natively() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping strict Scene3D stream test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let lights = casting_lights(false);
    // The second viewport has not faded in yet. It shares a translucent layer, so it stays
    // in the layer, and no raster pass may stumble over it.
    let scene_for = |frame: u32| Scene {
        nodes: vec![
            backdrop_rect(128.0),
            cube_viewport([16.0, 8.0, 96.0, 96.0], &lights, frame as f32 * 0.4),
            faded_layer(vec![
                backdrop_rect(20.0),
                SceneNode::Scene3D {
                    x: 40.0,
                    y: 40.0,
                    w: 32.0,
                    h: 32.0,
                    scene: Default::default(),
                    opacity: 0.0,
                },
            ]),
        ],
    };
    let config_for = |frame| FrameConfig::new(128, 128, frame, 30.0);
    let mut frames = 0;
    gpu.render_stream(
        4,
        &|f| Ok(scene_for(f)),
        &|f| config_for(f),
        &mut |f, rgba: &[u8]| {
            assert_scene3d_close(&format!("frame {f}"), rgba, &scene_for(f), &config_for(f));
            frames += 1;
            Ok(())
        },
    )
    .expect("strict mode renders a lit 3D scene on the GPU");
    assert_eq!(frames, 4);
    assert_eq!(gpu.cpu_island_frames(), 0);
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

/// A viewport that shares a translucent layer has no pass of its own. No raster pass may
/// draw it either, so the layer costs one bounded CPU island.
#[test]
fn a_viewport_in_a_translucent_layer_costs_a_bounded_island() {
    use crate::render_ir::{PassOp, RenderExecutor};
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping Scene3D island test");
        return;
    };
    let lights = casting_lights(false);
    let scene = Scene {
        nodes: vec![
            backdrop_rect(128.0),
            faded_layer(vec![
                backdrop_rect(40.0),
                cube_viewport([32.0, 32.0, 64.0, 64.0], &lights, 0.5),
            ]),
        ],
    };
    let cfg = FrameConfig::new(128, 128, 0, 30.0);
    let plan = gpu.compile_render_plan(&scene, &cfg).unwrap();
    let islands = plan
        .pass_order
        .iter()
        .filter_map(|pid| plan.graph.pass(*pid))
        .filter(|pass| {
            matches!(
                pass.op,
                PassOp::CpuIsland {
                    bounds: Some(_),
                    ..
                }
            )
        })
        .count();
    assert_eq!(islands, 1);
    let (image, report) = gpu.execute_plan(&plan, &cfg).unwrap();
    assert_eq!(report.cpu_island_passes, 1);
    assert_scene3d_close("translucent layer", image.as_raw(), &scene, &cfg);
}

/// Animations pass through viewports of no size and no opacity; strict mode must not
/// refuse them wherever they are.
#[test]
fn a_viewport_that_draws_nothing_costs_no_fallback() {
    use crate::scene::Transform2D;
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping empty Scene3D test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let empty = |w: f32, opacity: f32| SceneNode::Scene3D {
        x: 8.0,
        y: 8.0,
        w,
        h: 30.0,
        scene: Default::default(),
        opacity,
    };
    let cfg = FrameConfig::new(64, 64, 0, 30.0);
    for (label, nodes) in [
        ("no width", vec![empty(0.0, 1.0)]),
        ("no opacity", vec![empty(40.0, 0.0)]),
        (
            "in a translucent layer",
            vec![faded_layer(vec![backdrop_rect(40.0), empty(0.0, 1.0)])],
        ),
        (
            "under a rotated group",
            vec![SceneNode::Group {
                transform: Transform2D::translate(60.0, 4.0).with_rotate(90.0),
                opacity: 1.0,
                children: vec![backdrop_rect(40.0), empty(40.0, 0.0)],
            }],
        ),
    ] {
        let scene = Scene { nodes };
        let image = gpu
            .render_frame(&scene, &cfg)
            .unwrap_or_else(|error| panic!("{label}: {error}"));
        assert_scene3d_close(label, image.as_raw(), &scene, &cfg);
    }
    assert_eq!(gpu.cpu_island_frames(), 0);
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 0);
}

/// `render_frame` and `render_stream`, whose CPU islands render on a worker thread, must
/// both give the CPU frame.
fn assert_frame_and_stream_close(gpu: &WgpuBackend, label: &str, scene: &Scene, size: [u32; 2]) {
    let config_for = |frame| FrameConfig::new(size[0], size[1], frame, 30.0);
    let image = gpu.render_frame(scene, &config_for(0)).unwrap();
    assert_scene3d_close(label, image.as_raw(), scene, &config_for(0));
    let mut frames = 0;
    gpu.render_stream(
        3,
        &|_| Ok(scene.clone()),
        &|f| config_for(f),
        &mut |f, rgba: &[u8]| {
            assert_scene3d_close(&format!("{label}, frame {f}"), rgba, scene, &config_for(f));
            frames += 1;
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(frames, 3, "{label}");
}

#[test]
fn a_null_object_in_a_translucent_layer_moves_its_island() {
    use crate::scene::Transform2D;
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping null object island test");
        return;
    };
    let mut viewport = cube_viewport([0.0, 0.0, 70.0, 50.0], &casting_lights(false), 0.5);
    if let SceneNode::Scene3D { scene, .. } = &mut viewport {
        scene.background = crate::scene3d::Scene3DBackground::Solid {
            color: Color::rgb(220, 40, 40),
        };
    }
    let mut rectangle = backdrop_rect(50.0);
    if let SceneNode::Rect { fill, .. } = &mut rectangle {
        *fill = Color::rgb(220, 40, 40);
    }
    for (label, content) in [("viewport", viewport), ("rectangle", rectangle)] {
        let scene = Scene {
            nodes: vec![
                backdrop_rect(96.0),
                faded_layer(vec![SceneNode::NullObject {
                    id: Some("rig".into()),
                    transform: Transform2D::translate(80.0, 40.0),
                    opacity: 1.0,
                    children: vec![content, backdrop_rect(10.0)],
                }]),
            ],
        };
        assert_frame_and_stream_close(&gpu, label, &scene, [160, 96]);
    }
}

#[test]
fn a_turned_viewport_in_a_translucent_layer_keeps_its_resolution() {
    use crate::mesh3d::{Quat, Vec3};
    use crate::scene::Transform2D;
    use crate::scene3d::{
        Geometry3D, Material3D, Node3D, Scene3D, Scene3DBackground, Scene3DCamera, Transform3D,
    };
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping turned Scene3D island test");
        return;
    };
    // A fine grid facing the camera, which blurs visibly when drawn at a lower resolution.
    let mut content = Scene3D::new().with_camera(Scene3DCamera::perspective(
        Vec3::new(0.0, 0.0, 400.0),
        Vec3::new(0.0, 0.0, 0.0),
        45.0,
    ));
    content.background = Scene3DBackground::Solid {
        color: Color::WHITE,
    };
    content.add_node(
        Node3D::new(
            Geometry3D::Plane {
                width: 600.0,
                height: 450.0,
                subdivisions: 40,
            },
            Material3D::wireframe(Color::BLACK, 1.0),
        )
        .with_transform(Transform3D {
            rotation: Quat::from_euler(std::f32::consts::FRAC_PI_2, 0.0, 0.0),
            ..Transform3D::default()
        }),
    );
    // Mostly left of and above the canvas. The background is drawn by the GPU, which leaves
    // the layer to a bounded island.
    let scene = Scene {
        nodes: vec![
            backdrop_rect(160.0),
            faded_layer(vec![
                SceneNode::Group {
                    transform: Transform2D::translate(-185.0, -165.0).with_rotate(10.0),
                    opacity: 1.0,
                    children: vec![SceneNode::Scene3D {
                        x: 0.0,
                        y: 0.0,
                        w: 240.0,
                        h: 180.0,
                        scene: Box::new(content),
                        opacity: 1.0,
                    }],
                },
                backdrop_rect(4.0),
            ]),
        ],
    };
    assert_frame_and_stream_close(&gpu, "turned viewport", &scene, [160, 96]);
}

/// The CPU renderer draws a viewport of NaN opacity as an opaque one.
#[test]
fn viewports_of_non_finite_opacity_are_drawn_like_the_cpu_reference() {
    use crate::scene::Transform2D;
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping non-finite Scene3D opacity test");
        return;
    };
    let Ok(strict) = WgpuBackend::new() else {
        return;
    };
    let strict = strict.with_strict_gpu(true);
    let lights = casting_lights(false);
    let viewport = |node_opacity| {
        let mut node = cube_viewport([8.0, 4.0, 80.0, 56.0], &lights, 0.5);
        if let SceneNode::Scene3D { opacity, .. } = &mut node {
            *opacity = node_opacity;
        }
        node
    };
    let group = |transform, opacity, child| SceneNode::Group {
        transform,
        opacity,
        children: vec![child],
    };
    let still = Transform2D::default;
    let cfg = FrameConfig::new(96, 64, 0, 30.0);
    // Whether the viewport can still get a pass of its own.
    for (label, node, native) in [
        ("node NaN", viewport(f32::NAN), true),
        ("group NaN", group(still(), f32::NAN, viewport(1.0)), true),
        (
            "infinity times nothing",
            group(still(), f32::INFINITY, viewport(0.0)),
            true,
        ),
        (
            "node NaN under a turned group",
            group(still().with_rotate(5.0), 1.0, viewport(f32::NAN)),
            false,
        ),
        (
            "node NaN in a translucent layer",
            faded_layer(vec![backdrop_rect(20.0), viewport(f32::NAN)]),
            false,
        ),
    ] {
        let scene = Scene { nodes: vec![node] };
        let image = gpu.render_frame(&scene, &cfg).unwrap();
        assert_scene3d_close(label, image.as_raw(), &scene, &cfg);
        if native {
            let image = strict
                .render_frame(&scene, &cfg)
                .unwrap_or_else(|error| panic!("{label}: {error}"));
            assert_scene3d_close(label, image.as_raw(), &scene, &cfg);
        }
    }
}

/// The plan cache key writes NaN and infinity alike.
#[test]
fn a_plan_of_nan_3d_values_is_not_reused_for_infinite_ones() {
    use crate::mesh3d::Vec3;
    use crate::scene3d::{Geometry3D, Material3D, Node3D, Scene3D, Scene3DCamera, Scene3DLight};
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping non-finite plan cache test");
        return;
    };
    let scene_with = |far: f32| {
        let mut camera = Scene3DCamera::perspective(
            Vec3::new(0.0, 0.0, 20_000.0),
            Vec3::new(0.0, 0.0, 0.0),
            45.0,
        );
        camera.far_clip = far;
        let mut content = Scene3D::new().with_camera(camera);
        content.add_light(Scene3DLight::point(
            Vec3::new(0.0, 0.0, 10_000.0),
            Color::rgb(0, 255, 0),
            2.0,
            far,
        ));
        content.add_node(Node3D::new(
            Geometry3D::Cube { size: 9000.0 },
            Material3D::pbr(Color::WHITE, 0.0, 0.9),
        ));
        Scene {
            nodes: vec![SceneNode::Scene3D {
                x: 0.0,
                y: 0.0,
                w: 64.0,
                h: 64.0,
                scene: Box::new(content),
                opacity: 1.0,
            }],
        }
    };
    let cfg = FrameConfig::new(64, 64, 0, 30.0);
    for far in [f32::NAN, f32::INFINITY] {
        let scene = scene_with(far);
        let image = gpu.render_frame(&scene, &cfg).unwrap();
        assert_scene3d_close(&format!("far {far}"), image.as_raw(), &scene, &cfg);
    }
}

#[test]
fn nested_groups_place_a_3d_viewport_the_same_on_gpu_and_cpu() {
    use crate::scene::Transform2D;
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping nested Scene3D group test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let mut viewport = cube_viewport([2.0, 4.0, 40.0, 30.0], &casting_lights(false), 0.5);
    if let SceneNode::Scene3D { scene, .. } = &mut viewport {
        scene.background = crate::scene3d::Scene3DBackground::Solid {
            color: Color::rgb(10, 120, 60),
        };
    }
    let group = |transform, child| SceneNode::Group {
        transform,
        opacity: 1.0,
        children: vec![child],
    };
    let scene = Scene {
        nodes: vec![group(
            Transform2D::translate(40.0, 20.0),
            group(
                Transform2D::default().with_scale(1.5, 1.5),
                group(Transform2D::translate(4.0, 6.0), viewport),
            ),
        )],
    };
    let cfg = FrameConfig::new(160, 128, 0, 30.0);
    let image = gpu.render_frame(&scene, &cfg).unwrap();

    // The solid background fills the viewport, so what is drawn is its rectangle:
    // translate(40, 20) of scale(1.5) of translate(4, 6) of [2, 4, 40, 30].
    let drawn: Vec<(u32, u32)> = image
        .enumerate_pixels()
        .filter(|(_, _, pixel)| pixel.0[3] != 0)
        .map(|(x, y, _)| (x, y))
        .collect();
    let xs = || drawn.iter().map(|(x, _)| *x);
    let ys = || drawn.iter().map(|(_, y)| *y);
    assert_eq!(
        (xs().min(), ys().min(), xs().max(), ys().max()),
        (Some(49), Some(35), Some(108), Some(79))
    );
    assert_eq!(drawn.len(), 60 * 45);
    assert_scene3d_close("nested groups", image.as_raw(), &scene, &cfg);
}

#[test]
fn a_viewport_larger_than_the_device_limit_is_an_error() {
    use crate::scene3d::{frame::Viewport3D, prepare::prepare, Scene3D};
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping Scene3D limit test");
        return;
    };
    let max = gpu.ctx.device.limits().max_texture_dimension_2d;
    // The limit is checked first, so this target is never drawn into.
    let target = gpu
        .ctx
        .device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: super::types::RENDER_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default());
    for (width, height) in [(max + 1, 1), (1, max + 1)] {
        let frame = prepare(&Scene3D::new(), &Viewport3D::full(width, height));
        let error = gpu
            .scene3d
            .draw(&gpu.ctx, &frame, &target)
            .expect_err("oversized viewport")
            .to_string();
        assert!(error.contains("limit"), "{width}x{height}: {error}");
    }
}
