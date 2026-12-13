//! The GPU backend must not read files outside a sandboxed media policy.

use super::*;
use crate::scene::{BlendMode, Color, ImageFit, MaskMode, SceneFilter, SceneNode, VisualizerStyle};
use crate::security::MediaSecurityPolicy;
use std::path::{Path, PathBuf};

const SIZE: u32 = 32;
const RED_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="#f00"/></svg>"##;
const LOTTIE: &str = r#"{"v":"5.5.7","fr":30,"ip":0,"op":30,"w":32,"h":32,"ddd":0,"assets":[],"layers":[{"ddd":0,"ind":1,"ty":4,"nm":"shape","sr":1,"ks":{"o":{"a":0,"k":100},"r":{"a":0,"k":0},"p":{"a":0,"k":[16,16,0]},"a":{"a":0,"k":[0,0,0]},"s":{"a":0,"k":[100,100,100]}},"ao":0,"shapes":[{"ty":"el","p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[20,20]}},{"ty":"fl","c":{"a":0,"k":[1,0,0,1]},"o":{"a":0,"k":100},"r":1}],"ip":0,"op":30,"st":0,"bm":0}]}"#;

/// A temporary directory with a sandbox `root` and an `outside` sibling.
struct Sandbox {
    _dir: tempfile::TempDir,
    root: PathBuf,
    outside: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let root = root.canonicalize().unwrap();
        let outside = outside.canonicalize().unwrap();
        Self {
            _dir: dir,
            root,
            outside,
        }
    }

    fn policy(&self) -> MediaSecurityPolicy {
        MediaSecurityPolicy::sandboxed([&self.root])
    }
}

fn gpu() -> Option<WgpuBackend> {
    match WgpuBackend::new() {
        Ok(backend) => Some(backend),
        Err(error) => {
            println!("GPU backend unavailable; skipping GPU sandbox test: {error}");
            None
        }
    }
}

#[cfg(feature = "ffmpeg-cli")]
fn ffmpeg_available() -> bool {
    let available = ["ffmpeg", "ffprobe"].iter().all(|tool| {
        std::process::Command::new(tool)
            .arg("-version")
            .output()
            .is_ok()
    });
    if !available {
        println!("FFmpeg unavailable; skipping GPU sandbox video test");
    }
    available
}

fn render(backend: &WgpuBackend, node: SceneNode) -> Result<RgbaImage, RasterError> {
    backend.render_frame(
        &Scene { nodes: vec![node] },
        &FrameConfig::new(SIZE, SIZE, 0, 30.0),
    )
}

#[track_caller]
fn assert_blocked(result: Result<RgbaImage, RasterError>) {
    match result {
        Err(RasterError::SecurityViolation { path, .. }) => {
            assert!(path.contains("secret"), "unexpected path: {path}");
        }
        Err(other) => panic!("expected SecurityViolation, got {other:?}"),
        Ok(_) => panic!("a file outside the sandbox was rendered"),
    }
}

fn write_png(path: &Path) {
    image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]))
        .save(path)
        .unwrap();
}

fn write_gif(path: &Path) {
    let file = std::fs::File::create(path).unwrap();
    image::codecs::gif::GifEncoder::new(file)
        .encode_frame(image::Frame::new(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([255, 0, 0, 255]),
        )))
        .unwrap();
}

/// One second of a 8 kHz mono 16-bit square wave.
fn write_wav(path: &Path) {
    const RATE: u32 = 8000;
    let data_len = RATE * 2;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for sample in 0..RATE {
        let value: i16 = if (sample / 10) % 2 == 0 {
            12000
        } else {
            -12000
        };
        wav.extend_from_slice(&value.to_le_bytes());
    }
    std::fs::write(path, wav).unwrap();
}

#[cfg(feature = "ffmpeg-cli")]
fn write_video(path: &Path) {
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:size=16x16:rate=2:duration=1",
            "-an",
            "-c:v",
            "ffv1",
        ])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
}

fn write_font(path: &Path) {
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/fonts/NotoSans-Regular.ttf"),
        path,
    )
    .unwrap();
}

fn image_node(src: &Path) -> SceneNode {
    SceneNode::Image {
        src: src.display().to_string(),
        x: 0.0,
        y: 0.0,
        w: SIZE as f32,
        h: SIZE as f32,
        fit: ImageFit::Fill,
        opacity: 1.0,
    }
}

#[cfg(feature = "ffmpeg-cli")]
fn video_node(src: &Path) -> SceneNode {
    SceneNode::Video {
        src: src.display().to_string(),
        time: 0.0,
        looped: false,
        interpolation: crate::FrameInterpolationMode::FrameRepeat,
        time_remap: None,
        x: 0.0,
        y: 0.0,
        w: SIZE as f32,
        h: SIZE as f32,
        fit: ImageFit::Fill,
        opacity: 1.0,
    }
}

fn gif_node(src: &Path) -> SceneNode {
    SceneNode::Gif {
        src: src.display().to_string(),
        time: 0.0,
        x: 0.0,
        y: 0.0,
        w: SIZE as f32,
        h: SIZE as f32,
        playback_rate: 1.0,
        loop_behavior: crate::gif_cache::LoopBehavior::Loop,
        fit: ImageFit::Fill,
        opacity: 1.0,
    }
}

fn lottie_node(src: &Path) -> SceneNode {
    SceneNode::Lottie {
        src: src.display().to_string(),
        time: 0.0,
        x: 0.0,
        y: 0.0,
        w: SIZE as f32,
        h: SIZE as f32,
        playback_rate: 1.0,
        loop_behavior: crate::gif_cache::LoopBehavior::Loop,
        opacity: 1.0,
    }
}

fn visualizer_node(src: &Path) -> SceneNode {
    SceneNode::AudioVisualizer {
        src: src.display().to_string(),
        x: 0.0,
        y: 0.0,
        width: SIZE as f32,
        height: SIZE as f32,
        color: Color::WHITE,
        style: VisualizerStyle::default(),
        time: 0.5,
        opacity: 1.0,
    }
}

fn text_node(content: &str, font: &Path) -> SceneNode {
    SceneNode::Text {
        x: 0.0,
        y: 24.0,
        content: content.into(),
        font_size: 20.0,
        color: Color::WHITE,
        font_weight: 400,
        font_sources: vec![font.display().to_string()],
    }
}

/// A multiply-blended layer has no GPU path, so its children are drawn by the
/// CPU fallback.
fn fallback_layer(filters: Vec<SceneFilter>, child: SceneNode) -> SceneNode {
    SceneNode::Layer {
        opacity: 1.0,
        blend_mode: BlendMode::Multiply,
        clip: None,
        mask: None,
        mask_mode: MaskMode::Alpha,
        filters,
        shadow: None,
        children: vec![child],
    }
}

/// Write `name` outside the sandbox root and check that `node` cannot use it.
fn check_outside_file(name: &str, write: fn(&Path), node: fn(&Path) -> SceneNode) {
    let Some(gpu) = gpu() else { return };
    let sandbox = Sandbox::new();
    let secret = sandbox.outside.join(name);
    write(&secret);
    let gpu = gpu.with_security_policy(sandbox.policy());
    assert_blocked(render(&gpu, node(&secret)));
}

#[test]
fn gpu_sandbox_blocks_image_outside_root() {
    check_outside_file("secret.png", write_png, image_node);
}

#[cfg(unix)]
#[test]
fn gpu_sandbox_blocks_image_through_escaping_symlink() {
    let Some(gpu) = gpu() else { return };
    let sandbox = Sandbox::new();
    let secret = sandbox.outside.join("secret.png");
    write_png(&secret);
    let link = sandbox.root.join("secret-link.png");
    std::os::unix::fs::symlink(&secret, &link).unwrap();
    let gpu = gpu.with_security_policy(sandbox.policy());
    assert_blocked(render(&gpu, image_node(&link)));
}

#[test]
fn gpu_sandbox_blocks_svg_reference_outside_root() {
    let Some(gpu) = gpu() else { return };
    let sandbox = Sandbox::new();
    let secret = sandbox.outside.join("secret.svg");
    std::fs::write(&secret, RED_SVG).unwrap();
    let scene_svg = sandbox.root.join("scene.svg");
    std::fs::write(
        &scene_svg,
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="{}" width="4" height="4"/></svg>"#,
            secret.display()
        ),
    )
    .unwrap();
    let gpu = gpu.with_security_policy(sandbox.policy());
    assert_blocked(render(&gpu, image_node(&scene_svg)));
}

#[cfg(feature = "ffmpeg-cli")]
#[test]
fn gpu_sandbox_blocks_video_outside_root() {
    if !ffmpeg_available() {
        return;
    }
    check_outside_file("secret.mkv", write_video, video_node);
}

#[test]
fn gpu_sandbox_blocks_gif_outside_root() {
    check_outside_file("secret.gif", write_gif, gif_node);
}

#[test]
fn gpu_sandbox_blocks_lottie_outside_root() {
    check_outside_file(
        "secret.json",
        |path| std::fs::write(path, LOTTIE).unwrap(),
        lottie_node,
    );
}

#[test]
fn gpu_sandbox_blocks_audio_visualizer_source_outside_root() {
    check_outside_file("secret.wav", write_wav, visualizer_node);
}

#[test]
fn gpu_sandbox_blocks_font_outside_root() {
    check_outside_file("secret.ttf", write_font, |font| text_node("Hi", font));
}

#[test]
fn gpu_sandbox_blocks_font_outside_root_for_text_with_emoji() {
    check_outside_file("secret.ttf", write_font, |font| text_node("Hi 🔥", font));
}

#[test]
fn gpu_sandbox_blocks_image_outside_root_in_cpu_fallback() {
    check_outside_file("secret.png", write_png, |path| {
        fallback_layer(Vec::new(), image_node(path))
    });
}

#[test]
fn gpu_sandbox_blocks_wasm_plugin_outside_root() {
    check_outside_file(
        "secret.wasm",
        |path| std::fs::write(path, b"not a wasm module").unwrap(),
        |path| {
            fallback_layer(
                vec![SceneFilter::WasmPlugin {
                    plugin_name: path.display().to_string(),
                    wasm_bytes: None,
                    params: serde_json::Value::Null,
                }],
                SceneNode::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: SIZE as f32,
                    h: SIZE as f32,
                    fill: Color::WHITE,
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                },
            )
        },
    );
}

#[test]
fn gpu_sandbox_blocks_image_outside_root_in_stream() {
    let Some(gpu) = gpu() else { return };
    let sandbox = Sandbox::new();
    let secret = sandbox.outside.join("secret.png");
    write_png(&secret);
    let gpu = gpu.with_security_policy(sandbox.policy());
    let mut delivered = 0;
    let result = gpu.render_stream(
        1,
        &|_| {
            Ok(Scene {
                nodes: vec![image_node(&secret)],
            })
        },
        &|frame| FrameConfig::new(SIZE, SIZE, frame, 30.0),
        &mut |_frame, _pixels: &[u8]| {
            delivered += 1;
            Ok(())
        },
    );
    assert!(
        matches!(result, Err(RasterError::SecurityViolation { .. })),
        "expected SecurityViolation, got {result:?}"
    );
    assert_eq!(delivered, 0);
}

#[cfg(feature = "ffmpeg-cli")]
#[test]
fn gpu_sandbox_allows_files_inside_root() {
    let Some(gpu) = gpu() else { return };
    let sandbox = Sandbox::new();
    let png = sandbox.root.join("inner.png");
    let gif = sandbox.root.join("inner.gif");
    let lottie = sandbox.root.join("inner.json");
    let wav = sandbox.root.join("inner.wav");
    let font = sandbox.root.join("inner.ttf");
    write_png(&png);
    write_gif(&gif);
    std::fs::write(&lottie, LOTTIE).unwrap();
    write_wav(&wav);
    write_font(&font);
    let mut nodes = vec![
        image_node(&png),
        gif_node(&gif),
        lottie_node(&lottie),
        visualizer_node(&wav),
        text_node("Hi", &font),
        text_node("Hi 🔥", &font),
        fallback_layer(Vec::new(), image_node(&png)),
    ];
    if ffmpeg_available() {
        let video = sandbox.root.join("inner.mkv");
        write_video(&video);
        nodes.push(video_node(&video));
    }
    let gpu = gpu.with_security_policy(sandbox.policy());
    for node in nodes {
        let image = render(&gpu, node.clone())
            .unwrap_or_else(|error| panic!("{node:?} failed inside the root: {error}"));
        assert!(
            image.pixels().any(|pixel| pixel[3] > 0),
            "{node:?} is empty"
        );
    }
}

#[test]
fn changing_gpu_security_policy_discards_cached_images() {
    let Some(gpu) = gpu() else { return };
    let sandbox = Sandbox::new();
    let secret = sandbox.outside.join("secret.png");
    write_png(&secret);
    render(&gpu, image_node(&secret)).unwrap();
    render(&gpu, fallback_layer(Vec::new(), image_node(&secret))).unwrap();
    assert_eq!(gpu.gpu_image_cache_len(), 1);
    assert_eq!(gpu.image_cache.len(), 1);

    let gpu = gpu.with_security_policy(sandbox.policy());

    assert_eq!(gpu.gpu_image_cache_len(), 0);
    assert_eq!(gpu.image_cache.len(), 0);
    assert_blocked(render(&gpu, image_node(&secret)));
    assert_blocked(render(
        &gpu,
        fallback_layer(Vec::new(), image_node(&secret)),
    ));
}

/// The SVG itself is inside the root, so only discarding the image decoded
/// under the permissive policy makes the new policy see its reference.
#[test]
fn changing_gpu_security_policy_re_decodes_svg_inside_root() {
    let Some(gpu) = gpu() else { return };
    let sandbox = Sandbox::new();
    let secret = sandbox.outside.join("secret.svg");
    std::fs::write(&secret, RED_SVG).unwrap();
    let scene_svg = sandbox.root.join("scene.svg");
    std::fs::write(
        &scene_svg,
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="{}" width="4" height="4"/></svg>"#,
            secret.display()
        ),
    )
    .unwrap();
    render(&gpu, image_node(&scene_svg)).unwrap();
    render(&gpu, fallback_layer(Vec::new(), image_node(&scene_svg))).unwrap();

    let gpu = gpu.with_security_policy(sandbox.policy());

    assert_blocked(render(&gpu, image_node(&scene_svg)));
    assert_blocked(render(
        &gpu,
        fallback_layer(Vec::new(), image_node(&scene_svg)),
    ));
}

#[test]
fn changing_gpu_security_policy_discards_loaded_fonts() {
    let Some(gpu) = gpu() else { return };
    let sandbox = Sandbox::new();
    let secret = sandbox.outside.join("secret.ttf");
    write_font(&secret);
    render(&gpu, text_node("Hi", &secret)).unwrap();

    let gpu = gpu.with_security_policy(sandbox.policy());

    assert_blocked(render(&gpu, text_node("Hi", &secret)));
}
