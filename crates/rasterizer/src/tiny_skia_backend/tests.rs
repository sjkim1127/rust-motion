use super::*;
use crate::backend::FrameConfig;
use crate::scene::{
    BlendMode, ClipRegion, Color, ImageFit, MaskMode, Scene, SceneFilter, SceneNode, SceneShadow,
    TrackMatteMode, Transform2D,
};
use image::Rgba;

fn render(scene: &Scene, w: u32, h: u32) -> RgbaImage {
    let backend = TinySkiaBackend::new();
    let config = FrameConfig::new(w, h, 0, 30.0);
    backend.render_frame(scene, &config).expect("render failed")
}

#[test]
fn test_solid_red_rect() {
    let mut scene = Scene::new();
    scene.push(SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: 100.0,
        h: 100.0,
        fill: Color::rgb(255, 0, 0),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    });

    let img = render(&scene, 100, 100);
    let px = img.get_pixel(50, 50);
    assert_eq!(px[0], 255, "Red channel should be 255");
    assert_eq!(px[1], 0, "Green channel should be 0");
    assert_eq!(px[2], 0, "Blue channel should be 0");
}

#[test]
fn test_circle_center_pixel() {
    let mut scene = Scene::new();
    scene.push(SceneNode::Circle {
        cx: 100.0,
        cy: 100.0,
        r: 80.0,
        fill: Color::rgb(0, 0, 255),
        stroke: None,
        stroke_width: 0.0,
    });

    let img = render(&scene, 200, 200);
    let px = img.get_pixel(100, 100);
    assert_eq!(px[2], 255, "Blue channel at circle center should be 255");
}

#[test]
fn svg_elliptical_arcs_render_full_circles() {
    let scene = Scene {
        nodes: vec![SceneNode::Path {
            d: "M 50 0 A 50 50 0 1 0 50 100 A 50 50 0 1 0 50 0 Z".into(),
            fill: Some(Color::rgb(255, 0, 0)),
            stroke: None,
            stroke_width: 0.0,
            opacity: 1.0,
        }],
    };
    let image = render(&scene, 100, 100);

    assert!(image.get_pixel(50, 50)[0] > 240);
    assert_eq!(image.get_pixel(0, 0)[3], 0);
    assert_eq!(image.get_pixel(99, 99)[3], 0);
}

#[test]
fn svg_arc_flags_select_the_expected_pie_quadrant() {
    let scene = Scene {
        nodes: vec![SceneNode::Path {
            d: "M 50 50 L 50 0 A 50 50 0 0 1 100 50 Z".into(),
            fill: Some(Color::rgb(0, 255, 0)),
            stroke: None,
            stroke_width: 0.0,
            opacity: 1.0,
        }],
    };
    let image = render(&scene, 100, 100);

    assert!(image.get_pixel(75, 25)[1] > 240);
    assert_eq!(image.get_pixel(25, 25)[3], 0);
    assert_eq!(image.get_pixel(75, 75)[3], 0);
}

#[test]
fn test_transparent_background() {
    let scene = Scene::new(); // empty
    let img = render(&scene, 64, 64);
    let px = img.get_pixel(32, 32);
    assert_eq!(px[3], 0, "Empty scene should be fully transparent");
}

#[test]
fn test_linear_gradient_renders() {
    use crate::scene::GradientStop;
    let mut scene = Scene::new();
    scene.push(SceneNode::LinearGradient {
        x: 0.0,
        y: 0.0,
        w: 200.0,
        h: 100.0,
        angle_deg: 90.0,
        stops: vec![
            GradientStop {
                position: 0.0,
                color: Color::rgb(255, 0, 0),
            },
            GradientStop {
                position: 1.0,
                color: Color::rgb(0, 0, 255),
            },
        ],
    });

    let img = render(&scene, 200, 100);
    // Left pixel should be more red than blue
    let left = img.get_pixel(5, 50);
    let right = img.get_pixel(195, 50);
    assert!(left[0] > left[2], "Left side of gradient should be redder");
    assert!(
        right[2] > right[0],
        "Right side of gradient should be bluer"
    );
}

#[test]
fn test_group_with_opacity() {
    let mut scene = Scene::new();
    scene.push(SceneNode::Group {
        transform: Default::default(),
        opacity: 0.5,
        children: vec![SceneNode::Rect {
            x: 10.0,
            y: 10.0,
            w: 80.0,
            h: 80.0,
            fill: Color::rgb(255, 255, 255),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        }],
    });

    let img = render(&scene, 100, 100);
    let px = img.get_pixel(50, 50);
    // At 50% opacity over transparent, alpha should be ~127
    assert!(
        px[3] > 50 && px[3] < 200,
        "Group opacity should reduce alpha"
    );
}

fn composited_layer(children: Vec<SceneNode>) -> SceneNode {
    SceneNode::Layer {
        opacity: 1.0,
        blend_mode: BlendMode::Normal,
        clip: None,
        mask: None,
        mask_mode: MaskMode::Alpha,
        filters: Vec::new(),
        shadow: None,
        children,
    }
}

fn solid_rect(fill: Color, x: f32, y: f32, w: f32, h: f32) -> SceneNode {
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

#[test]
fn layer_rect_clip_limits_pixels() {
    let mut layer = composited_layer(vec![solid_rect(
        Color::rgb(255, 0, 0),
        0.0,
        0.0,
        64.0,
        64.0,
    )]);
    let SceneNode::Layer { clip, .. } = &mut layer else {
        unreachable!();
    };
    *clip = Some(ClipRegion::Rect {
        x: 16.0,
        y: 16.0,
        w: 32.0,
        h: 32.0,
        corner_radius: 0.0,
    });
    let image = render(&Scene { nodes: vec![layer] }, 64, 64);

    assert_eq!(image.get_pixel(32, 32), &Rgba([255, 0, 0, 255]));
    assert_eq!(image.get_pixel(8, 8)[3], 0);
}

#[test]
fn opaque_normal_layer_matches_direct_children() {
    let children = vec![
        solid_rect(Color::rgb(255, 0, 0), 4.0, 5.0, 20.0, 12.0),
        solid_rect(Color::rgb(0, 0, 255), 12.0, 9.0, 20.0, 12.0),
    ];
    let direct = render(
        &Scene {
            nodes: children.clone(),
        },
        40,
        32,
    );
    let layered = render(
        &Scene {
            nodes: vec![composited_layer(children)],
        },
        40,
        32,
    );

    assert_eq!(direct, layered);
}

#[test]
fn transparent_layer_does_not_render_children() {
    let layer = SceneNode::Layer {
        opacity: 0.0,
        blend_mode: BlendMode::Normal,
        clip: None,
        mask: None,
        mask_mode: MaskMode::Alpha,
        filters: vec![SceneFilter::Blur { sigma: 20.0 }],
        shadow: Some(SceneShadow {
            offset_x: 10.0,
            offset_y: 10.0,
            blur_sigma: 5.0,
            color: Color::WHITE,
        }),
        children: vec![solid_rect(Color::WHITE, 0.0, 0.0, 40.0, 32.0)],
    };
    let image = render(&Scene { nodes: vec![layer] }, 40, 32);

    assert!(image.pixels().all(|pixel| pixel[3] == 0));
}

#[test]
fn layer_alpha_mask_controls_coverage() {
    let mut layer = composited_layer(vec![solid_rect(
        Color::rgb(255, 0, 0),
        0.0,
        0.0,
        64.0,
        64.0,
    )]);
    let SceneNode::Layer { mask, .. } = &mut layer else {
        unreachable!();
    };
    *mask = Some(vec![solid_rect(Color::WHITE, 0.0, 0.0, 32.0, 64.0)]);
    let image = render(&Scene { nodes: vec![layer] }, 64, 64);

    assert_eq!(image.get_pixel(16, 32), &Rgba([255, 0, 0, 255]));
    assert_eq!(image.get_pixel(48, 32)[3], 0);
}

#[test]
fn layer_luminance_mask_uses_rendered_color() {
    let mut layer = composited_layer(vec![solid_rect(
        Color::rgb(0, 0, 255),
        0.0,
        0.0,
        64.0,
        64.0,
    )]);
    let SceneNode::Layer {
        mask, mask_mode, ..
    } = &mut layer
    else {
        unreachable!();
    };
    *mask_mode = MaskMode::Luminance;
    *mask = Some(vec![
        solid_rect(Color::WHITE, 0.0, 0.0, 32.0, 64.0),
        solid_rect(Color::BLACK, 32.0, 0.0, 32.0, 64.0),
    ]);
    let image = render(&Scene { nodes: vec![layer] }, 64, 64);

    assert_eq!(image.get_pixel(16, 32), &Rgba([0, 0, 255, 255]));
    assert_eq!(image.get_pixel(48, 32)[3], 0);
}

#[test]
fn layer_alpha_inverted_mask_inverts_coverage() {
    let mut layer = composited_layer(vec![solid_rect(
        Color::rgb(255, 0, 0),
        0.0,
        0.0,
        64.0,
        64.0,
    )]);
    let SceneNode::Layer {
        mask, mask_mode, ..
    } = &mut layer
    else {
        unreachable!();
    };
    *mask_mode = MaskMode::AlphaInverted;
    *mask = Some(vec![solid_rect(Color::WHITE, 0.0, 0.0, 32.0, 64.0)]);
    let image = render(&Scene { nodes: vec![layer] }, 64, 64);

    // x: 0..32 is masked out (inverted alpha)
    assert_eq!(image.get_pixel(16, 32)[3], 0);
    // x: 32..64 remains visible
    assert_eq!(image.get_pixel(48, 32), &Rgba([255, 0, 0, 255]));
}

#[test]
fn layer_luminance_inverted_mask_inverts_luma() {
    let mut layer = composited_layer(vec![solid_rect(
        Color::rgb(0, 255, 0),
        0.0,
        0.0,
        64.0,
        64.0,
    )]);
    let SceneNode::Layer {
        mask, mask_mode, ..
    } = &mut layer
    else {
        unreachable!();
    };
    *mask_mode = MaskMode::LuminanceInverted;
    *mask = Some(vec![
        solid_rect(Color::WHITE, 0.0, 0.0, 32.0, 64.0),
        solid_rect(Color::BLACK, 32.0, 0.0, 32.0, 64.0),
    ]);
    let image = render(&Scene { nodes: vec![layer] }, 64, 64);

    // White has luma 1.0 -> inverted luma 0.0 -> masked out
    assert_eq!(image.get_pixel(16, 32)[3], 0);
    // Black has luma 0.0 -> inverted luma 1.0 -> full opacity
    assert_eq!(image.get_pixel(48, 32), &Rgba([0, 255, 0, 255]));
}

#[test]
fn track_matte_alpha_and_inverted() {
    let target = solid_rect(Color::rgb(255, 0, 0), 0.0, 0.0, 64.0, 64.0);
    let matte = solid_rect(Color::WHITE, 0.0, 0.0, 32.0, 64.0);

    // Alpha mode
    let scene_alpha = Scene {
        nodes: vec![SceneNode::TrackMatte {
            target: Box::new(target.clone()),
            matte: Box::new(matte.clone()),
            mode: TrackMatteMode::Alpha,
        }],
    };
    let img_alpha = render(&scene_alpha, 64, 64);
    assert_eq!(img_alpha.get_pixel(16, 32), &Rgba([255, 0, 0, 255]));
    assert_eq!(img_alpha.get_pixel(48, 32)[3], 0);

    // AlphaInverted mode
    let scene_inv = Scene {
        nodes: vec![SceneNode::TrackMatte {
            target: Box::new(target),
            matte: Box::new(matte),
            mode: TrackMatteMode::AlphaInverted,
        }],
    };
    let img_inv = render(&scene_inv, 64, 64);
    assert_eq!(img_inv.get_pixel(16, 32)[3], 0);
    assert_eq!(img_inv.get_pixel(48, 32), &Rgba([255, 0, 0, 255]));
}

#[test]
fn track_matte_luma_and_inverted() {
    let target = solid_rect(Color::rgb(0, 0, 255), 0.0, 0.0, 64.0, 64.0);
    let matte = SceneNode::Group {
        transform: Default::default(),
        opacity: 1.0,
        children: vec![
            solid_rect(Color::WHITE, 0.0, 0.0, 32.0, 64.0),
            solid_rect(Color::BLACK, 32.0, 0.0, 32.0, 64.0),
        ],
    };

    // Luma mode: White passes target, Black blocks
    let scene_luma = Scene {
        nodes: vec![SceneNode::TrackMatte {
            target: Box::new(target.clone()),
            matte: Box::new(matte.clone()),
            mode: TrackMatteMode::Luma,
        }],
    };
    let img_luma = render(&scene_luma, 64, 64);
    assert_eq!(img_luma.get_pixel(16, 32), &Rgba([0, 0, 255, 255]));
    assert_eq!(img_luma.get_pixel(48, 32)[3], 0);

    // LumaInverted mode: White blocks, Black passes target
    let scene_luma_inv = Scene {
        nodes: vec![SceneNode::TrackMatte {
            target: Box::new(target),
            matte: Box::new(matte),
            mode: TrackMatteMode::LumaInverted,
        }],
    };
    let img_luma_inv = render(&scene_luma_inv, 64, 64);
    assert_eq!(img_luma_inv.get_pixel(16, 32)[3], 0);
    assert_eq!(img_luma_inv.get_pixel(48, 32), &Rgba([0, 0, 255, 255]));
}

#[test]
fn null_object_transforms_children_without_pixel_overhead() {
    let scene = Scene {
        nodes: vec![SceneNode::NullObject {
            id: Some("controller".into()),
            transform: Transform2D::translate(20.0, 10.0),
            opacity: 0.5,
            children: vec![solid_rect(Color::rgb(255, 0, 0), 0.0, 0.0, 20.0, 20.0)],
        }],
    };
    let img = render(&scene, 64, 64);

    // Outside child: NullObject draws NO pixels itself
    assert_eq!(img.get_pixel(5, 5)[3], 0);
    assert_eq!(img.get_pixel(50, 50)[3], 0);

    // Inside transformed child (translated by (20, 10)):
    let child_px = img.get_pixel(25, 15);
    assert!(
        (child_px[0] as i32 - 128).abs() <= 2,
        "premultiplied red should be ~128"
    );
    assert!(
        (child_px[3] as i32 - 128).abs() <= 2,
        "alpha should be ~128 due to opacity 0.5"
    );
}

#[test]
fn layer_multiply_blends_with_destination() {
    let background = solid_rect(Color::rgb(200, 100, 50), 0.0, 0.0, 32.0, 32.0);
    let mut layer = composited_layer(vec![solid_rect(
        Color::rgb(128, 255, 255),
        0.0,
        0.0,
        32.0,
        32.0,
    )]);
    let SceneNode::Layer { blend_mode, .. } = &mut layer else {
        unreachable!();
    };
    *blend_mode = BlendMode::Multiply;
    let image = render(
        &Scene {
            nodes: vec![background, layer],
        },
        32,
        32,
    );
    let pixel = image.get_pixel(16, 16);

    assert!((98..=102).contains(&pixel[0]));
    assert!((98..=102).contains(&pixel[1]));
    assert!((48..=52).contains(&pixel[2]));
}

#[test]
fn layer_filters_apply_in_order() {
    let mut layer = composited_layer(vec![solid_rect(
        Color::rgb(255, 0, 0),
        0.0,
        0.0,
        16.0,
        16.0,
    )]);
    let SceneNode::Layer { filters, .. } = &mut layer else {
        unreachable!();
    };
    *filters = vec![
        SceneFilter::Grayscale { amount: 1.0 },
        SceneFilter::Opacity { amount: 0.5 },
    ];
    let image = render(&Scene { nodes: vec![layer] }, 16, 16);
    let pixel = image.get_pixel(8, 8);

    assert!((26..=28).contains(&pixel[0]));
    assert!((26..=28).contains(&pixel[1]));
    assert!((26..=28).contains(&pixel[2]));
    assert!((127..=128).contains(&pixel[3]));
}

#[test]
fn layer_shadow_uses_masked_alpha_and_blur() {
    let mut layer = composited_layer(vec![solid_rect(Color::WHITE, 8.0, 8.0, 12.0, 12.0)]);
    let SceneNode::Layer { shadow, .. } = &mut layer else {
        unreachable!();
    };
    *shadow = Some(SceneShadow {
        offset_x: 20.0,
        offset_y: 0.0,
        blur_sigma: 2.0,
        color: Color::rgb(255, 0, 0),
    });
    let image = render(&Scene { nodes: vec![layer] }, 48, 32);
    let shadow_pixel = image.get_pixel(34, 14);

    assert!(shadow_pixel[0] > 0);
    assert_eq!(shadow_pixel[1], 0);
    assert_eq!(shadow_pixel[2], 0);
    assert!(image.get_pixel(26, 14)[3] > 0, "blur should expand alpha");
}

#[test]
fn invalid_layer_filter_returns_scene_error() {
    let mut layer = composited_layer(Vec::new());
    let SceneNode::Layer { filters, .. } = &mut layer else {
        unreachable!();
    };
    filters.push(SceneFilter::Blur { sigma: f32::NAN });
    let error = TinySkiaBackend::headless()
        .render_frame(
            &Scene { nodes: vec![layer] },
            &FrameConfig::new(16, 16, 0, 30.0),
        )
        .unwrap_err();

    assert!(error.to_string().contains("Scene compositing error"));
    assert!(error.to_string().contains("blur sigma"));
}

#[test]
fn missing_explicit_font_returns_asset_error() {
    let scene = Scene {
        nodes: vec![SceneNode::Text {
            x: 0.0,
            y: 16.0,
            content: "missing".into(),
            font_size: 16.0,
            color: Color::WHITE,
            font_weight: 400,
            font_sources: vec!["/rust-motion/does-not-exist.ttf".into()],
        }],
    };
    let error = TinySkiaBackend::headless()
        .render_frame(&scene, &FrameConfig::new(64, 32, 0, 30.0))
        .unwrap_err();

    assert!(error.to_string().contains("Font asset error"));
    assert!(error.to_string().contains("does-not-exist.ttf"));
}

#[test]
fn local_image_is_fitted_and_decoded_once() {
    let path = std::env::temp_dir().join(format!(
        "rust-motion-rasterizer-image-{}.png",
        std::process::id()
    ));
    RgbaImage::from_pixel(4, 2, Rgba([255, 0, 0, 255]))
        .save(&path)
        .unwrap();

    let scene = Scene {
        nodes: vec![SceneNode::Image {
            src: path.display().to_string(),
            x: 0.0,
            y: 0.0,
            w: 4.0,
            h: 4.0,
            fit: ImageFit::Contain,
            opacity: 1.0,
        }],
    };
    let backend = TinySkiaBackend::headless();
    let config = FrameConfig::new(4, 4, 0, 30.0);
    let first = backend.render_frame(&scene, &config).unwrap();
    let second = backend.render_frame(&scene, &config).unwrap();

    assert_eq!(first.get_pixel(2, 0)[3], 0, "letterbox should be clear");
    assert_eq!(first.get_pixel(2, 2), &Rgba([255, 0, 0, 255]));
    assert_eq!(first, second);
    assert_eq!(backend.images.len(), 1);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn missing_image_returns_an_asset_error() {
    let path = std::env::temp_dir().join(format!(
        "rust-motion-missing-image-{}.png",
        std::process::id()
    ));
    let scene = Scene {
        nodes: vec![SceneNode::Image {
            src: path.display().to_string(),
            x: 0.0,
            y: 0.0,
            w: 4.0,
            h: 4.0,
            fit: ImageFit::Cover,
            opacity: 1.0,
        }],
    };
    let error = TinySkiaBackend::headless()
        .render_frame(&scene, &FrameConfig::new(4, 4, 0, 30.0))
        .unwrap_err();

    assert!(error.to_string().contains("Image asset error"));
    assert!(error.to_string().contains("rust-motion-missing-image"));
}

#[cfg(feature = "ffmpeg-cli")]
#[test]
fn video_frame_is_decoded_and_cached() {
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_err()
    {
        eprintln!("skipping video decode test: FFmpeg is unavailable");
        return;
    }

    let dir = std::env::temp_dir().join(format!(
        "rust-motion-video-frame-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("red.mkv");
    let generated = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=16x16:r=2:d=7",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=7",
            "-shortest",
            "-c:v",
            "ffv1",
            "-c:a",
            "pcm_s16le",
        ])
        .arg(&source)
        .status()
        .unwrap();
    assert!(generated.success());

    let scene = Scene {
        nodes: vec![SceneNode::Video {
            src: source.display().to_string(),
            time: 0.0,
            looped: false,
            x: 0.0,
            y: 0.0,
            w: 16.0,
            h: 16.0,
            fit: ImageFit::Cover,
            opacity: 1.0,
            interpolation: Default::default(),
            time_remap: None,
        }],
    };
    let backend = TinySkiaBackend::headless();
    let config = FrameConfig::new(16, 16, 0, 2.0);
    let first = backend.render_frame(&scene, &config).unwrap();
    let mut next_scene = scene.clone();
    let SceneNode::Video { time, .. } = &mut next_scene.nodes[0] else {
        unreachable!();
    };
    *time = 0.5;
    let second = backend.render_frame(&next_scene, &config).unwrap();

    let pixel = first.get_pixel(8, 8);
    assert!(pixel[0] > 240 && pixel[1] < 20 && pixel[2] < 20);
    assert_eq!(first, second);
    assert!(backend.videos.bytes() > 0);
    assert_eq!(
        backend.videos.spawn_count(),
        1,
        "sequential frames should reuse one persistent decoder"
    );

    let mut jump_scene = scene.clone();
    let SceneNode::Video { time, .. } = &mut jump_scene.nodes[0] else {
        unreachable!();
    };
    *time = 6.5;
    backend.render_frame(&jump_scene, &config).unwrap();
    assert_eq!(
        backend.videos.spawn_count(),
        2,
        "large seeks should restart"
    );

    let mut reverse_scene = scene.clone();
    let SceneNode::Video { time, .. } = &mut reverse_scene.nodes[0] else {
        unreachable!();
    };
    *time = 1.0;
    backend.render_frame(&reverse_scene, &config).unwrap();
    assert_eq!(
        backend.videos.spawn_count(),
        3,
        "uncached reverse seeks should restart"
    );

    let mut loop_scene = scene.clone();
    let SceneNode::Video { time, looped, .. } = &mut loop_scene.nodes[0] else {
        unreachable!();
    };
    *time = 7.25;
    *looped = true;
    backend.render_frame(&loop_scene, &config).unwrap();

    let mut eof_scene = scene.clone();
    let SceneNode::Video { time, .. } = &mut eof_scene.nodes[0] else {
        unreachable!();
    };
    *time = 20.0;
    backend.render_frame(&eof_scene, &config).unwrap();
    assert_eq!(backend.videos.decoder_count(), 1);

    let metadata = crate::probe_video_metadata(source.to_str().unwrap()).unwrap();
    assert_eq!((metadata.width, metadata.height), (16, 16));
    assert_eq!((metadata.display_width, metadata.display_height), (16, 16));
    assert_eq!(metadata.fps, Some(2.0));
    assert_eq!(metadata.audio_stream_indices.len(), 1);
    assert!(metadata.duration.is_some_and(|duration| duration >= 7.0));

    backend.shutdown_media();
    assert_eq!(backend.videos.decoder_count(), 0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn test_scene3d_rendering_via_backend() {
    let mut scene3d = crate::scene3d::Scene3D::new()
        .with_camera(crate::scene3d::Scene3DCamera::perspective(
            crate::mesh3d::Vec3::new(0.0, 0.0, 150.0),
            crate::mesh3d::Vec3::new(0.0, 0.0, 0.0),
            60.0,
        ))
        .with_background(crate::scene3d::Scene3DBackground::Solid {
            color: Color::rgb(10, 20, 30),
        });

    scene3d.add_light(crate::scene3d::Scene3DLight::ambient(Color::WHITE, 0.4));
    scene3d.add_light(crate::scene3d::Scene3DLight::directional(
        crate::mesh3d::Vec3::new(1.0, 1.0, -1.0),
        Color::WHITE,
        0.8,
    ));

    scene3d.add_node(crate::scene3d::Node3D::new(
        crate::scene3d::Geometry3D::Cube { size: 50.0 },
        crate::scene3d::Material3D::pbr(Color::rgb(0, 220, 100), 0.5, 0.5),
    ));

    let mut scene = Scene::new();
    scene.push(SceneNode::Scene3D {
        x: 0.0,
        y: 0.0,
        w: 200.0,
        h: 200.0,
        scene: Box::new(scene3d),
        opacity: 1.0,
    });

    let img = render(&scene, 200, 200);
    let center_px = img.get_pixel(100, 100);
    assert!(
        center_px[1] > 50,
        "Green channel should be rendered from the 3D cube"
    );
}

fn text_node(x: f32, y: f32, content: &str, font_size: f32) -> SceneNode {
    SceneNode::Text {
        x,
        y,
        content: content.into(),
        font_size,
        color: Color::WHITE,
        font_weight: 400,
        font_sources: vec![],
    }
}

fn group_node(transform: Transform2D, children: Vec<SceneNode>) -> SceneNode {
    SceneNode::Group {
        transform,
        opacity: 1.0,
        children,
    }
}

/// Bounding box (min_x, min_y, max_x, max_y) of pixels with visible alpha.
fn ink_bounds(img: &RgbaImage) -> Option<(u32, u32, u32, u32)> {
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for (x, y, px) in img.enumerate_pixels() {
        if px[3] > 64 {
            bounds = Some(match bounds {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
        }
    }
    bounds
}

#[test]
fn text_in_translated_group_follows_translation() {
    let grouped = Scene {
        nodes: vec![group_node(
            Transform2D {
                tx: 100.0,
                ty: 60.0,
                ..Default::default()
            },
            vec![text_node(0.0, 20.0, "Moved", 20.0)],
        )],
    };
    let direct = Scene {
        nodes: vec![text_node(100.0, 80.0, "Moved", 20.0)],
    };
    let grouped_img = render(&grouped, 240, 140);
    let direct_img = render(&direct, 240, 140);
    let bounds = ink_bounds(&grouped_img).expect("grouped text should draw ink");
    assert!(
        bounds.0 >= 100 && bounds.1 >= 60,
        "text stayed near origin: {bounds:?}"
    );
    assert_eq!(
        grouped_img.as_raw(),
        direct_img.as_raw(),
        "translated group must match text drawn at the translated position"
    );
}

#[test]
fn null_object_applies_its_transform_after_the_ones_inside_it() {
    let inner = group_node(
        Transform2D::translate(10.0, 0.0),
        vec![solid_rect(Color::rgb(255, 0, 0), 0.0, 0.0, 10.0, 10.0)],
    );
    let scene = Scene {
        nodes: vec![SceneNode::NullObject {
            id: None,
            transform: Transform2D::translate(5.0, 5.0).with_scale_uniform(2.0),
            opacity: 1.0,
            children: vec![inner],
        }],
    };
    // (10..20, 0..10) * 2 + (5, 5); the bounds are inclusive.
    assert_eq!(ink_bounds(&render(&scene, 64, 64)), Some((25, 5, 44, 24)));
}

#[test]
fn text_in_scaled_group_is_rasterized_at_scaled_size() {
    let grouped = Scene {
        nodes: vec![group_node(
            Transform2D {
                tx: 10.0,
                ty: 20.0,
                scale_x: 2.0,
                scale_y: 2.0,
                ..Default::default()
            },
            vec![text_node(0.0, 10.0, "Scaled", 16.0)],
        )],
    };
    // world = scale * local + translation => origin (10, 40), size 32.
    let direct = Scene {
        nodes: vec![text_node(10.0, 40.0, "Scaled", 32.0)],
    };
    let unscaled = Scene {
        nodes: vec![text_node(10.0, 40.0, "Scaled", 16.0)],
    };
    let grouped_img = render(&grouped, 240, 120);
    let direct_img = render(&direct, 240, 120);
    assert_eq!(
        grouped_img.as_raw(),
        direct_img.as_raw(),
        "uniformly scaled group must match text rasterized at the scaled size"
    );
    let (gx0, gy0, gx1, gy1) = ink_bounds(&grouped_img).expect("grouped text ink");
    let (ux0, uy0, ux1, uy1) = ink_bounds(&render(&unscaled, 240, 120)).expect("unscaled ink");
    assert!(
        (gx1 - gx0) > (ux1 - ux0) * 3 / 2 && (gy1 - gy0) > (uy1 - uy0) * 3 / 2,
        "scaled text should be about twice as large"
    );
}

#[test]
fn text_in_rotated_group_is_rotated() {
    let content = "Rotate";
    let upright = Scene {
        nodes: vec![text_node(40.0, 60.0, content, 24.0)],
    };
    // world = rotate(90°) * local + translation: (x, y) -> (160 - y, x),
    // which keeps the rotated text inside the canvas.
    let rotated = Scene {
        nodes: vec![group_node(
            Transform2D {
                tx: 160.0,
                rotate_deg: 90.0,
                ..Default::default()
            },
            vec![text_node(40.0, 60.0, content, 24.0)],
        )],
    };
    let (ux0, uy0, ux1, uy1) = ink_bounds(&render(&upright, 200, 200)).expect("upright ink");
    let (rx0, ry0, rx1, ry1) = ink_bounds(&render(&rotated, 200, 200)).expect("rotated ink");
    let (uw, uh) = (ux1 - ux0, uy1 - uy0);
    let (rw, rh) = (rx1 - rx0, ry1 - ry0);
    assert!(uw > uh, "upright text should be wider than tall");
    assert!(
        rh > rw,
        "rotated text should be taller than wide: {rw}x{rh}"
    );
    assert!(
        rw.abs_diff(uh) <= 2 && rh.abs_diff(uw) <= 2,
        "rotation should swap extents: upright {uw}x{uh}, rotated {rw}x{rh}"
    );
}

#[test]
fn text_with_emoji_in_translated_group_follows_translation() {
    let grouped = Scene {
        nodes: vec![group_node(
            Transform2D {
                tx: 50.0,
                ty: 30.0,
                ..Default::default()
            },
            vec![text_node(0.0, 24.0, "Hi 😀 there", 20.0)],
        )],
    };
    let direct = Scene {
        nodes: vec![text_node(50.0, 54.0, "Hi 😀 there", 20.0)],
    };
    let grouped_img = render(&grouped, 240, 100);
    assert!(ink_bounds(&grouped_img).is_some_and(|b| b.0 >= 50 && b.1 >= 30));
    assert_eq!(grouped_img.as_raw(), render(&direct, 240, 100).as_raw());
}

#[test]
fn changing_security_policy_discards_svg_decoded_under_the_old_one() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let outside = dir.path().join("outside.svg");
    std::fs::write(
        &outside,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="#f00"/></svg>"##,
    )
    .unwrap();
    let outside = outside.canonicalize().unwrap();
    let source = root.join("scene.svg");
    std::fs::write(
        &source,
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="{}" width="4" height="4"/></svg>"#,
            outside.display()
        ),
    )
    .unwrap();
    let scene = Scene {
        nodes: vec![SceneNode::Image {
            src: source.display().to_string(),
            x: 0.0,
            y: 0.0,
            w: 4.0,
            h: 4.0,
            fit: ImageFit::Contain,
            opacity: 1.0,
        }],
    };
    let config = FrameConfig::new(4, 4, 0, 30.0);
    let backend = TinySkiaBackend::headless();
    backend.render_frame(&scene, &config).unwrap();

    let backend =
        backend.with_security_policy(crate::security::MediaSecurityPolicy::sandboxed([&root]));
    let error = backend.render_frame(&scene, &config).unwrap_err();

    assert!(matches!(error, RasterError::SecurityViolation { .. }));
}

#[test]
fn sandbox_blocks_font_source_outside_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let outside = dir.path().join("outside.ttf");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fonts/latin.ttf"),
        &outside,
    )
    .unwrap();
    let backend =
        TinySkiaBackend::new_with_policy(crate::security::MediaSecurityPolicy::sandboxed([&root]));
    for content in ["Hi", "Hi 🔥"] {
        let scene = Scene {
            nodes: vec![SceneNode::Text {
                x: 0.0,
                y: 24.0,
                content: content.into(),
                font_size: 20.0,
                color: Color::WHITE,
                font_weight: 400,
                font_sources: vec![outside.display().to_string()],
            }],
        };

        let error = backend
            .render_frame(&scene, &FrameConfig::new(32, 32, 0, 30.0))
            .unwrap_err();

        assert!(
            matches!(error, RasterError::SecurityViolation { .. }),
            "{content}: {error:?}"
        );
    }
}

#[test]
fn sandbox_blocks_wasm_plugin_outside_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let outside = dir.path().join("outside.wasm");
    std::fs::write(&outside, b"not a wasm module").unwrap();
    // An empty layer takes the filter validation shortcut, which loads plugins too.
    let scene = Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![crate::scene::SceneFilter::WasmPlugin {
                plugin_name: outside.display().to_string(),
                wasm_bytes: None,
                params: serde_json::Value::Null,
            }],
            shadow: None,
            children: Vec::new(),
        }],
    };
    let backend =
        TinySkiaBackend::headless_with_policy(crate::security::MediaSecurityPolicy::sandboxed([
            &root,
        ]));

    let error = backend
        .render_frame(&scene, &FrameConfig::new(4, 4, 0, 30.0))
        .unwrap_err();

    assert!(
        matches!(error, RasterError::SecurityViolation { .. }),
        "{error:?}"
    );
}

#[test]
fn box_blur_sliding_window_matches_direct_reference_exactly() {
    let reference_box_blur = |pixmap: &tiny_skia::Pixmap, radius: usize| -> Vec<u8> {
        let w = pixmap.width() as usize;
        let h = pixmap.height() as usize;
        if radius == 0 {
            return pixmap.data().to_vec();
        }
        let k = (radius * 2 + 1) as u32;
        let src = pixmap.data();
        let mut horiz = vec![0u8; src.len()];
        for y in 0..h {
            for x in 0..w {
                let mut sums = [0u32; 4];
                for sx in x.saturating_sub(radius)..=x.saturating_add(radius).min(w - 1) {
                    let i = (y * w + sx) * 4;
                    for c in 0..4 {
                        sums[c] += u32::from(src[i + c]);
                    }
                }
                let o = (y * w + x) * 4;
                for c in 0..4 {
                    horiz[o + c] = (sums[c] / k) as u8;
                }
            }
        }
        let mut out = vec![0u8; src.len()];
        for y in 0..h {
            for x in 0..w {
                let mut sums = [0u32; 4];
                for sy in y.saturating_sub(radius)..=y.saturating_add(radius).min(h - 1) {
                    let i = (sy * w + x) * 4;
                    for c in 0..4 {
                        sums[c] += u32::from(horiz[i + c]);
                    }
                }
                let o = (y * w + x) * 4;
                for c in 0..4 {
                    out[o + c] = (sums[c] / k) as u8;
                }
            }
        }
        out
    };

    for (w, h) in [(17u32, 37u32), (64, 19), (7, 5)] {
        let mut base = tiny_skia::Pixmap::new(w, h).unwrap();
        for (i, b) in base.data_mut().iter_mut().enumerate() {
            *b = ((i * 73 + 19) % 256) as u8;
        }
        for radius in [0usize, 1, 3, 9, 25] {
            let expected = reference_box_blur(&base, radius);
            let mut actual = base.clone();
            super::filters::box_blur(&mut actual, radius);
            assert_eq!(actual.data(), expected.as_slice(), "{w}x{h} r={radius}");
        }
    }
}

#[test]
fn apply_photo_filter_unsharp_cropped_matches_full_surface_exactly() {
    use rust_motion_geom::Rect;
    let (w, h) = (96u32, 72u32);
    let mut pixmap = tiny_skia::Pixmap::new(w, h).unwrap();
    for y in 20..52 {
        for x in 24..64 {
            let idx = (y * w + x) as usize * 4;
            let a = if x < 34 { 180u8 } else { 255u8 };
            let r = ((x * 5) % a as u32) as u8;
            let g = ((y * 7) % a as u32) as u8;
            let b = (((x + y) * 3) % a as u32) as u8;
            pixmap.data_mut()[idx..idx + 4].copy_from_slice(&[r, g, b, a]);
        }
    }
    let params = rust_motion_algo::FilterParams::UnsharpMask {
        amount: 120.0,
        radius: 2.5,
        threshold: 3.0,
    };
    let full_rect = Rect::new(0, 0, w as i32, h as i32);
    let full_surf = super::filters::pixmap_to_surface(&pixmap);
    let full_out =
        rust_motion_algo::apply_in(&full_surf, &params, full_rect, full_rect, None, full_rect);
    let expected = super::filters::surface_to_pixmap(&full_out, w, h).unwrap();

    let mut actual = pixmap;
    super::filters::apply_photo_filter(&mut actual, &params).unwrap();
    assert_eq!(actual.data(), expected.data());
}

/// Every node treats an opacity above 1 as 1, as animations that overshoot
/// expect. It must not thicken soft edges or brighten colours.
#[test]
fn opacity_above_one_draws_like_one() {
    use crate::mesh3d::Vec3;
    use crate::scene3d::{Geometry3D, Material3D, Node3D, Scene3D, Scene3DCamera, Scene3DLight};

    let vector = |opacity| {
        let path = rust_motion_doc::Path::new(vec![rust_motion_doc::Subpath::polygon(&[
            (16.0, 16.0),
            (48.0, 16.0),
            (30.0, 48.0),
        ])]);
        SceneNode::VectorShape {
            path,
            fill: Some(Color::rgb(230, 90, 60)),
            stroke_color: None,
            stroke_width: 0.0,
            opacity,
        }
    };
    let stroke = |opacity| SceneNode::AnimatedStroke {
        stroke: crate::paint::Stroke {
            brush: crate::paint::BrushSettings {
                size: 10.0,
                color: [0.4, 0.2, 0.1, 1.0],
                ..Default::default()
            },
            points: vec![
                crate::paint::StrokePoint::new(8.0, 32.0, 0.5),
                crate::paint::StrokePoint::new(56.0, 32.0, 1.0),
            ],
        },
        progress: 1.0,
        color: None,
        opacity,
    };
    let solid = |opacity| {
        let mut content = Scene3D::new().with_camera(Scene3DCamera::perspective(
            Vec3::new(30.0, 40.0, 140.0),
            Vec3::new(0.0, 0.0, 0.0),
            45.0,
        ));
        content.add_light(Scene3DLight::ambient(Color::WHITE, 0.4));
        content.add_node(Node3D::new(
            Geometry3D::Cube { size: 40.0 },
            Material3D::pbr(Color::rgba(65, 195, 240, 128), 0.3, 0.4),
        ));
        SceneNode::Scene3D {
            x: 0.0,
            y: 0.0,
            w: 64.0,
            h: 64.0,
            scene: Box::new(content),
            opacity,
        }
    };
    let cases: [(&str, &dyn Fn(f32) -> SceneNode); 3] = [
        ("vector shape", &vector),
        ("animated stroke", &stroke),
        ("3D scene", &solid),
    ];
    for (name, node) in cases {
        let draw = |opacity| {
            let scene = Scene {
                nodes: vec![node(opacity)],
            };
            render(&scene, 64, 64)
        };
        let full = draw(1.0);
        assert!(full.pixels().any(|p| p.0[3] > 0), "{name} draws nothing");
        assert!(
            draw(2.0) == full,
            "{name}: opacity 2 differs from opacity 1"
        );
    }
}
