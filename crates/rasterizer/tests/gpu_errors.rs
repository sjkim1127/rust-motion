//! What the GPU backend does with work the adapter cannot take: it must render it
//! on the CPU or return an error, and never abort the process.
//!
//! These tests need a wgpu adapter. Without one they print a notice and pass;
//! set `RUST_MOTION_REQUIRE_GPU=1` to turn that into a failure.
#![cfg(feature = "gpu")]

use image::{Rgba, RgbaImage};
use rust_motion_rasterizer::backend::{FrameConfig, RasterizerBackend};
use rust_motion_rasterizer::{
    BlendMode, Color, ImageFit, MaskMode, RasterError, Scene, SceneFilter, SceneNode,
    TinySkiaBackend, WgpuBackend,
};

/// Wider than the largest texture any adapter offers (32768), and only two
/// pixels high, so the file and its pixels stay small.
const TOO_WIDE: u32 = 40_000;

const CONFIG: FrameConfig = FrameConfig {
    width: 64,
    height: 32,
    frame: 0,
    fps: 30.0,
};

fn gpu_or_skip(test: &str) -> Option<WgpuBackend> {
    match WgpuBackend::new() {
        Ok(backend) => Some(backend),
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

/// A red-to-the-left, blue-to-the-right image that no GPU texture can hold,
/// drawn over the whole frame.
fn scene_with_oversized_image(dir: &std::path::Path) -> Scene {
    let path = dir.join("wide.png");
    RgbaImage::from_fn(TOO_WIDE, 2, |x, _| {
        if x < TOO_WIDE / 2 {
            Rgba([255, 0, 0, 255])
        } else {
            Rgba([0, 0, 255, 255])
        }
    })
    .save(&path)
    .expect("write the test image");

    let mut scene = Scene::new();
    scene.nodes.push(SceneNode::Image {
        src: path.display().to_string(),
        x: 0.0,
        y: 0.0,
        w: CONFIG.width as f32,
        h: CONFIG.height as f32,
        fit: ImageFit::Fill,
        opacity: 1.0,
    });
    scene
}

#[test]
fn an_image_larger_than_a_texture_is_rendered_like_the_cpu() {
    let Some(gpu) = gpu_or_skip("an_image_larger_than_a_texture_is_rendered_like_the_cpu") else {
        return;
    };
    let dir = tempfile::tempdir().expect("temporary directory");
    let scene = scene_with_oversized_image(dir.path());

    let expected = TinySkiaBackend::new()
        .render_frame(&scene, &CONFIG)
        .expect("CPU render");
    let actual = gpu.render_frame(&scene, &CONFIG).expect("GPU render");

    assert_eq!(actual.as_raw(), expected.as_raw());
    assert_eq!(gpu.render_stats().cpu_fallback_frames, 1);
    let reason = gpu.last_cpu_fallback_reason().expect("a fallback reason");
    assert!(reason.contains("40000x2"), "reason: {reason}");
}

fn rect(x: f32, fill: Color) -> SceneNode {
    SceneNode::Rect {
        x,
        y: 0.0,
        w: 32.0,
        h: 32.0,
        fill,
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    }
}

fn layer(blend_mode: BlendMode, filters: Vec<SceneFilter>, children: Vec<SceneNode>) -> SceneNode {
    SceneNode::Layer {
        opacity: 1.0,
        blend_mode,
        clip: None,
        mask: None,
        mask_mode: MaskMode::Alpha,
        filters,
        shadow: None,
        children,
    }
}

// The filter splits the frame into passes. The image and the blend after it
// share one, so falling back for that pass alone would blend against nothing.
#[test]
fn an_oversized_image_does_not_change_how_a_later_layer_blends() {
    let Some(gpu) = gpu_or_skip("an_oversized_image_does_not_change_how_a_later_layer_blends")
    else {
        return;
    };
    let dir = tempfile::tempdir().expect("temporary directory");
    let SceneNode::Image { src, .. } = scene_with_oversized_image(dir.path()).nodes.remove(0)
    else {
        unreachable!("the helper draws an image");
    };
    let mut scene = Scene::new();
    scene.nodes = vec![
        layer(
            BlendMode::Normal,
            vec![SceneFilter::Blur { sigma: 2.0 }],
            vec![rect(16.0, Color::rgb(128, 128, 128))],
        ),
        SceneNode::Image {
            src,
            x: 0.0,
            y: 0.0,
            w: 8.0,
            h: 8.0,
            fit: ImageFit::Fill,
            opacity: 1.0,
        },
        layer(
            BlendMode::Multiply,
            Vec::new(),
            vec![rect(16.0, Color::rgb(240, 160, 40))],
        ),
    ];

    let expected = TinySkiaBackend::new()
        .render_frame(&scene, &CONFIG)
        .expect("CPU render");
    let actual = gpu.render_frame(&scene, &CONFIG).expect("GPU render");

    assert_eq!(actual.get_pixel(32, 16), expected.get_pixel(32, 16));
}

#[test]
fn strict_mode_reports_the_oversized_image_instead_of_falling_back() {
    let Some(gpu) = gpu_or_skip("strict_mode_reports_the_oversized_image_instead_of_falling_back")
    else {
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let dir = tempfile::tempdir().expect("temporary directory");
    let scene = scene_with_oversized_image(dir.path());

    let error = gpu
        .render_frame(&scene, &CONFIG)
        .expect_err("strict mode must not render on the CPU");

    assert!(matches!(error, RasterError::Frame { .. }), "got {error:?}");
    assert!(error.to_string().contains("40000x2"), "got {error}");
}

// The GPU-native path has no CPU fallback, so it says so before the device sees
// the picture, and the backend stays usable.
#[test]
fn an_oversized_image_has_no_gpu_texture_and_the_backend_stays_usable() {
    let Some(gpu) = gpu_or_skip("an_oversized_image_has_no_gpu_texture") else {
        return;
    };
    let dir = tempfile::tempdir().expect("temporary directory");
    let scene = scene_with_oversized_image(dir.path());

    let frame = gpu
        .render_frame_gpu(&scene, &CONFIG, |_, _, _| {})
        .expect_err("no GPU texture holds the image");
    let stream = gpu
        .render_stream_gpu(1, &|_| Ok(scene.clone()), &|_| CONFIG, |_, _, _, _| {})
        .expect_err("no GPU texture holds the image");

    assert!(matches!(frame, RasterError::Scene(_)), "got {frame:?}");
    assert!(matches!(stream, RasterError::Scene(_)), "got {stream:?}");
    gpu.render_frame(&Scene::new(), &CONFIG)
        .expect("a later render");
}
