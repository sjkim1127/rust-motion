//! The alpha contract of rendered frames.
//!
//! A frame holds premultiplied RGBA8. Opacity is applied to it once, and formats that store
//! straight alpha, such as PNG and WebP, get it converted on the way out.

use image::{Rgba, RgbaImage};
use rust_motion_affinity::synth::{self, tag, Method, F};
use rust_motion_psd::builder::{LayerSpec, PixelData, PsdBuilder};
use rust_motion_rasterizer::{
    render_affinity_to_image, render_affinity_to_pixmap, render_all_frames, render_emoji,
    render_parallel, render_psd_to_image, render_psd_to_pixmap, render_still_fallible,
    render_to_video, save_frame, Color, FrameConfig, HwAccel, MediaSecurityPolicy,
    NativeRenderConfig, PipeConfig, RasterizerBackend, RenderControl, Scene, SceneNode,
    StillImageFormat, TinySkiaBackend,
};
use serde_json::json;
use std::path::Path;

fn backend() -> TinySkiaBackend {
    TinySkiaBackend::headless_with_policy(MediaSecurityPolicy::Permissive)
}

fn render(scene: &Scene) -> RgbaImage {
    backend()
        .render_frame(scene, &FrameConfig::new(64, 64, 0, 30.0))
        .expect("render")
}

fn scene(node: serde_json::Value) -> Scene {
    let mut scene = Scene::new();
    scene.push(serde_json::from_value::<SceneNode>(node).expect("scene node"));
    scene
}

fn rect(color: Color) -> Scene {
    let mut scene = Scene::new();
    scene.push(SceneNode::Rect {
        x: 0.0,
        y: 0.0,
        w: 64.0,
        h: 64.0,
        fill: color,
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    });
    scene
}

fn assert_premultiplied(image: &RgbaImage) {
    for (x, y, pixel) in image.enumerate_pixels() {
        assert!(
            pixel[0] <= pixel[3] && pixel[1] <= pixel[3] && pixel[2] <= pixel[3],
            "pixel ({x}, {y}) is not premultiplied: {:?}",
            pixel.0
        );
    }
}

#[track_caller]
fn assert_near(actual: Rgba<u8>, expected: [u8; 4], tolerance: u8) {
    assert!(
        actual
            .0
            .iter()
            .zip(expected)
            .all(|(a, b)| a.abs_diff(b) <= tolerance),
        "pixel is {:?}, expected {expected:?}",
        actual.0
    );
}

fn shader(opacity: f32) -> serde_json::Value {
    json!({"Shader": {
        "x": 0.0, "y": 0.0, "w": 64.0, "h": 64.0,
        "source": "return vec4<f32>(uv.x, uv.y, 0.25, 1.0);",
        "params": [1.0, 1.0, 1.0, 1.0],
        "opacity": opacity,
    }})
}

#[test]
fn shader_placeholder_applies_opacity_once_to_premultiplied_pixels() {
    let opaque = render(&scene(shader(1.0)));
    let node = render(&scene(shader(0.5)));
    let group = render(&scene(json!({"Group": {
        "transform": {"tx": 0.0, "ty": 0.0, "scale_x": 1.0, "scale_y": 1.0, "rotate_deg": 0.0},
        "opacity": 0.5,
        "children": [shader(1.0)],
    }})));
    for half in [&node, &group] {
        assert_premultiplied(half);
        for (full, half) in opaque.pixels().zip(half.pixels()) {
            assert_near(*half, full.0.map(|channel| channel.div_ceil(2)), 1);
        }
    }
}

#[test]
fn svg_images_are_premultiplied_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("half.svg");
    std::fs::write(
        &path,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64">
             <rect width="64" height="64" fill="#ff0000" fill-opacity="0.5"/>
           </svg>"##,
    )
    .unwrap();
    let image = render(&scene(json!({"Image": {
        "src": path, "x": 0.0, "y": 0.0, "w": 64.0, "h": 64.0, "fit": "fill", "opacity": 1.0,
    }})));
    assert_near(*image.get_pixel(32, 32), [128, 0, 0, 128], 1);
}

#[test]
fn lottie_frames_are_premultiplied_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("half.json");
    std::fs::write(
        &path,
        r#"{"v":"5.7.6","fr":30,"ip":0,"op":30,"w":64,"h":64,"layers":[{
             "ty":4,"nm":"half","ip":0,"op":30,"st":0,
             "ks":{"o":{"a":0,"k":100},"p":{"a":0,"k":[0,0,0]},"a":{"a":0,"k":[0,0,0]},
                   "s":{"a":0,"k":[100,100,100]},"r":{"a":0,"k":0}},
             "shapes":[{"ty":"gr","it":[
               {"ty":"rc","p":{"a":0,"k":[32,32]},"s":{"a":0,"k":[64,64]},"r":{"a":0,"k":0}},
               {"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":50}},
               {"ty":"tr","a":{"a":0,"k":[0,0]},"p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},
                "r":{"a":0,"k":0},"o":{"a":0,"k":100}}
             ]}]}]}"#,
    )
    .unwrap();
    let image = render(&scene(json!({"Lottie": {
        "src": path, "x": 0.0, "y": 0.0, "w": 64.0, "h": 64.0,
    }})));
    assert_near(*image.get_pixel(32, 32), [128, 0, 0, 128], 2);
}

#[test]
fn emoji_sprites_have_straight_alpha() {
    let sprite = render_emoji("❤", 64).expect("heart");
    // A red sprite: with straight alpha, its antialiased edge stays red while alpha falls, so red
    // exceeds alpha somewhere. Premultiplied pixels never do.
    assert!(
        sprite
            .pixels()
            .any(|pixel| pixel[3] > 0 && pixel[3] < 200 && pixel[0] > 200),
        "no translucent edge pixel keeps the full colour"
    );
}

#[test]
fn psd_pixmap_holds_the_pixels_of_the_rendered_frame() {
    let mut builder = PsdBuilder::new(8, 8);
    builder.push_layer(LayerSpec::new(
        "half",
        0,
        0,
        8,
        8,
        PixelData::Rgba8([255, 0, 0, 128].repeat(64)),
    ));
    let bytes = builder.to_bytes().expect("build PSD");
    let frame = render_psd_to_image(&bytes).expect("render image");
    let pixmap = render_psd_to_pixmap(&bytes).expect("render pixmap");
    assert_near(*frame.get_pixel(4, 4), [128, 0, 0, 128], 1);
    assert_eq!(pixmap.data(), frame.as_raw().as_slice());
}

/// An 8x8 page holding one artboard whose background is red at half coverage.
fn half_red_artboard() -> Vec<u8> {
    let bounds = F::F64s(vec![0.0, 0.0, 8.0, 8.0]);
    let colour = F::Def(
        5,
        vec![tag(b"RGBA")],
        vec![(tag(b"_col"), F::F64s(vec![1.0, 0.0, 0.0, 128.0 / 255.0]))],
    );
    let fill = F::Def(4, vec![tag(b"FilS")], vec![(tag(b"Colr"), colour)]);
    let artboard = F::Def(
        3,
        vec![tag(b"ShpN")],
        vec![
            (tag(b"ShpB"), bounds.clone()),
            (tag(b"ABEn"), F::Bool(true)),
            (tag(b"BFFl"), F::Shared(vec![fill])),
        ],
    );
    let spread = F::Def(
        2,
        vec![tag(b"Sprd")],
        vec![
            (tag(b"SprB"), bounds),
            (tag(b"Chld"), F::Shared(vec![artboard])),
        ],
    );
    let document = synth::stream(&[(
        tag(b"DocR"),
        F::Def(
            1,
            vec![tag(b"DocN")],
            vec![(tag(b"Chld"), F::Shared(vec![spread]))],
        ),
    )]);
    synth::container(&[("doc.dat", &document, Method::Zlib)], None)
}

#[test]
fn affinity_pixmap_holds_the_pixels_of_the_rendered_frame() {
    let bytes = half_red_artboard();
    let frame = render_affinity_to_image(&bytes).expect("render image");
    let pixmap = render_affinity_to_pixmap(&bytes).expect("render pixmap");
    assert_near(*frame.get_pixel(4, 4), [128, 0, 0, 128], 1);
    assert_eq!(pixmap.data(), frame.as_raw().as_slice());
}

/// White at half coverage: premultiplied, the frame holds 128 in every channel.
const HALF_WHITE: Color = Color::rgba(255, 255, 255, 128);

#[track_caller]
fn assert_straight_half_white(path: &Path) {
    let image = image::open(path).expect("open output").to_rgba8();
    assert_near(*image.get_pixel(32, 32), [255, 255, 255, 128], 1);
}

#[test]
fn still_images_are_written_with_straight_alpha() {
    let dir = tempfile::tempdir().unwrap();
    for (format, name) in [
        (StillImageFormat::Png, "still.png"),
        (StillImageFormat::WebP, "still.webp"),
    ] {
        let path = dir.path().join(name);
        render_still_fallible(
            &backend(),
            64,
            64,
            30.0,
            0,
            &path,
            format,
            &RenderControl::new(),
            |_| Ok::<_, String>(rect(HALF_WHITE)),
        )
        .unwrap();
        assert_straight_half_white(&path);
    }
}

#[test]
fn png_sequences_are_written_with_straight_alpha() {
    let dir = tempfile::tempdir().unwrap();
    let sequential = NativeRenderConfig::new(64, 64, 30.0, 2, dir.path().join("sequential"));
    let parallel = NativeRenderConfig::new(64, 64, 30.0, 2, dir.path().join("parallel"));
    let mut paths = render_all_frames(&backend(), &sequential, |_| rect(HALF_WHITE)).unwrap();
    paths.extend(render_parallel(&backend(), &parallel, |_| rect(HALF_WHITE)).unwrap());
    let single = dir.path().join("single.png");
    save_frame(&render(&rect(HALF_WHITE)), &single).unwrap();
    paths.push(single);
    for path in paths {
        assert_straight_half_white(&path);
    }
}

fn first_frame_mean_luma(path: &Path) -> f64 {
    let mut demuxer = rust_motion_media_container::Mp4Demuxer::open_path(path).unwrap();
    let track = demuxer.video_tracks()[0].clone();
    let mut decoder = rust_motion_h264dec::Decoder::new();
    decoder.configure_avcc(&track.codec_config).unwrap();
    let mut pictures = Vec::new();
    let mut sample = Vec::new();
    for index in 0..track.samples.len() {
        demuxer.read_sample(0, index, &mut sample).unwrap();
        pictures.extend(decoder.decode(&sample, index as i64).unwrap());
    }
    pictures.extend(decoder.flush());
    let picture = &pictures[0];
    let (width, height) = (picture.width as usize, picture.height as usize);
    let total: u64 = picture
        .y
        .chunks(picture.y_stride)
        .take(height)
        .flat_map(|row| &row[..width])
        .map(|&value| u64::from(value))
        .sum();
    total as f64 / (width * height) as f64
}

/// Video has no alpha, so a translucent frame is shown over black: white at half coverage is
/// mid grey, which is luma 126 in limited-range BT.709.
fn assert_h264_composites_over_black_once(hw_accel: HwAccel) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("half.mp4");
    let config = PipeConfig::new(64, 64, 30.0, 2, &path).with_hw_accel(hw_accel);
    render_to_video(&backend(), &config, |_| rect(HALF_WHITE)).unwrap();
    let luma = first_frame_mean_luma(&path);
    assert!((luma - 126.0).abs() <= 6.0, "mean luma is {luma:.1}");
}

#[test]
fn software_h264_composites_translucent_frames_once() {
    assert_h264_composites_over_black_once(HwAccel::Disabled);
}

#[cfg(target_os = "macos")]
#[test]
fn videotoolbox_h264_composites_translucent_frames_once() {
    assert_h264_composites_over_black_once(HwAccel::VideoToolbox);
}
