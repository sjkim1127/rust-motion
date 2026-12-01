// The FFmpeg-generated variants of these tests exist only with `ffmpeg-cli`; the default build runs
// the committed-fixture tests below, which read H.264 with the built-in decoder.

/// H.264 + AAC MP4 source decoded by the built-in H.264 decoder; the output is validated with the
/// built-in MP4 probe, so no FFmpeg is involved.
#[test]
fn native_h264_fixture_source_is_decoded_and_re_encoded_without_ffmpeg() {
    let source = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/h264_aac_64x64_5fps.mp4"
    );
    let temp_dir = tempfile::tempdir().unwrap();
    let output = temp_dir.path().join("output.mp4");
    let config =
        rust_motion_rasterizer::PipeConfig::new(64, 64, 5.0, 5, &output).with_concurrency(2);
    rust_motion_rasterizer::render_to_video(
        &rust_motion_rasterizer::TinySkiaBackend::headless(),
        &config,
        move |frame| rust_motion_rasterizer::Scene {
            nodes: vec![rust_motion_rasterizer::SceneNode::Video {
                src: source.to_string(),
                time: frame as f64 / 5.0,
                looped: false,
                x: 0.0,
                y: 0.0,
                w: 64.0,
                h: 64.0,
                fit: rust_motion_rasterizer::ImageFit::Cover,
                opacity: 1.0,
                interpolation: Default::default(),
                time_remap: None,
            }],
        },
    )
    .unwrap();
    let meta = rust_motion_media::get_video_metadata(&output).unwrap();
    assert_eq!((meta.width, meta.height), (64, 64));
    assert_eq!(meta.duration_in_frames, 5);
    let probe = rust_motion_rasterizer::probe_video_metadata(source).unwrap();
    assert_eq!(probe.codec_name.as_deref(), Some("h264"));
    assert_eq!((probe.width, probe.height), (64, 64));
}
#[cfg(feature = "ffmpeg-cli")]
use rust_motion_rasterizer::{
    render_to_video, AudioTrack, ImageFit, PipeConfig, Scene, SceneNode, TinySkiaBackend,
};
#[cfg(feature = "ffmpeg-cli")]
use std::fs;
#[cfg(feature = "ffmpeg-cli")]
use std::process::Command;

#[cfg(all(feature = "rhai", feature = "ffmpeg-cli"))]
use rust_motion_cli::{execute_render_command, RenderBackend, RenderRequest};

#[cfg(feature = "ffmpeg-cli")]
fn command_available(name: &str) -> bool {
    Command::new(name)
        .arg("-version")
        .output()
        .is_ok_and(|output| output.status.success())
}

// Generates the H.264 + AAC source with FFmpeg and cross-checks the output with FFprobe.
#[cfg(feature = "ffmpeg-cli")]
#[test]
fn native_video_frames_and_audio_are_encoded_together() {
    if !command_available("ffmpeg") || !command_available("ffprobe") {
        eprintln!("Skipping native media integration test: FFmpeg tools are unavailable");
        return;
    }

    let temp_dir = std::env::temp_dir().join(format!(
        "rust_motion_native_media_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&temp_dir).unwrap();
    let source = temp_dir.join("source.mp4");
    let output = temp_dir.join("output.mp4");

    let generated = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x64:rate=5:duration=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=1",
            "-shortest",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ])
        .arg(&source)
        .status()
        .unwrap();
    assert!(generated.success(), "failed to generate source media");

    let mut audio = AudioTrack::new(source.display().to_string());
    audio.duration = Some(0.2);
    let config = PipeConfig::new(64, 64, 5.0, 5, &output)
        .with_concurrency(2)
        .with_audio_tracks([audio]);
    let source_for_frames = source.display().to_string();
    render_to_video(&TinySkiaBackend::headless(), &config, move |frame| Scene {
        nodes: vec![SceneNode::Video {
            src: source_for_frames.clone(),
            time: frame as f64 / 5.0,
            looped: false,
            x: 0.0,
            y: 0.0,
            w: 64.0,
            h: 64.0,
            fit: ImageFit::Cover,
            opacity: 1.0,
            interpolation: Default::default(),
            time_remap: None,
        }],
    })
    .unwrap();

    let streams = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type",
            "-of",
            "csv=p=0",
        ])
        .arg(&output)
        .output()
        .unwrap();
    assert!(streams.status.success());
    let streams = String::from_utf8_lossy(&streams.stdout);
    assert!(streams.lines().any(|line| line == "video"));
    assert!(streams.lines().any(|line| line == "audio"));
    assert!(fs::metadata(&output).unwrap().len() > 1_000);

    let duration = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(&output)
        .output()
        .unwrap();
    let duration: f64 = String::from_utf8_lossy(&duration.stdout)
        .trim()
        .parse()
        .unwrap();
    assert!(
        duration >= 0.9,
        "short audio truncated video to {duration}s"
    );

    fs::remove_dir_all(temp_dir).unwrap();
}

#[cfg(all(feature = "rhai", feature = "ffmpeg-cli"))]
#[tokio::test]
async fn rhai_media_nodes_flow_through_the_cli_renderer() {
    if !command_available("ffmpeg") || !command_available("ffprobe") {
        eprintln!("Skipping Rhai media integration test: FFmpeg tools are unavailable");
        return;
    }

    let temp_dir = std::env::temp_dir().join(format!(
        "rust_motion_rhai_media_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&temp_dir).unwrap();
    let source = temp_dir.join("source.mp4");
    let script = temp_dir.join("media.rhai");
    let props = temp_dir.join("props.json");
    let output = temp_dir.join("rhai-output.mp4");

    let generated = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:size=64x64:rate=5:duration=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:sample_rate=48000:duration=1",
            "-shortest",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ])
        .arg(&source)
        .status()
        .unwrap();
    assert!(generated.success());

    fs::write(
        &script,
        r#"
            fn render(ctx, props) {
                let output = scene();
                output.video(0.0, 0.0, ctx.width.to_float(), ctx.height.to_float(), props.src, ctx.frame.to_float() / ctx.fps, "cover", 1.0);
                output.audio(props.src, 0.0, 0.0, 0.0, 1.0, 1.0, false);
                output
            }
        "#,
    )
    .unwrap();
    fs::write(
        &props,
        serde_json::json!({"src": source.display().to_string()}).to_string(),
    )
    .unwrap();

    execute_render_command(&RenderRequest {
        composition: None,
        script: Some(script),
        props: Some(props),
        output: output.clone(),
        audio: Vec::new(),
        width: 64,
        height: 64,
        scale: 1.0,
        fps: 5.0,
        duration: 5,
        backend: RenderBackend::Native,
        codec: rust_motion_cli::RenderCodec::H264,
        frame_start: 0,
        frame_end: None,
        frame_step: 1,
        concurrency: None,
        timeout_seconds: None,
        crf: 18,
        preset: "fast".into(),
        hw_accel: rust_motion_rasterizer::HwAccel::Disabled,
        encoder: rust_motion_rasterizer::EncoderBackend::Auto,
        sandbox_roots: Vec::new(),
        permissive: false,
    })
    .await
    .unwrap();

    let streams = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type",
            "-of",
            "csv=p=0",
        ])
        .arg(&output)
        .output()
        .unwrap();
    let streams = String::from_utf8_lossy(&streams.stdout);
    assert!(streams.lines().any(|line| line == "video"));
    assert!(streams.lines().any(|line| line == "audio"));

    fs::remove_dir_all(temp_dir).unwrap();
}

#[cfg(all(target_os = "macos", feature = "metal"))]
#[tokio::test]
async fn cli_metal_backend_renders_zero_copy_hevc_mp4_without_ffmpeg() {
    use rust_motion_cli::{execute_render_command, RenderBackend, RenderCodec, RenderRequest};

    let temp_dir = tempfile::tempdir().unwrap();
    let output = temp_dir.path().join("cli_metal_hevc.mp4");

    execute_render_command(&RenderRequest {
        composition: Some("HelloWorld".into()),
        script: None,
        props: None,
        output: output.clone(),
        audio: Vec::new(),
        width: 320,
        height: 180,
        scale: 1.0,
        fps: 30.0,
        duration: 10,
        backend: RenderBackend::Metal,
        codec: RenderCodec::H265,
        frame_start: 0,
        frame_end: None,
        frame_step: 1,
        concurrency: Some(2),
        timeout_seconds: None,
        crf: 20,
        preset: "fast".into(),
        hw_accel: rust_motion_rasterizer::HwAccel::Auto,
        encoder: rust_motion_rasterizer::EncoderBackend::Native,
        sandbox_roots: Vec::new(),
        permissive: false,
    })
    .await
    .unwrap();

    assert!(output.is_file());
    let meta = rust_motion_media::get_video_metadata(&output).unwrap();
    assert_eq!(meta.width, 320);
    assert_eq!(meta.height, 180);
    assert!(meta.duration_in_seconds > 0.25);
    assert_eq!(meta.duration_in_frames, 10);
    #[cfg(feature = "ffmpeg-cli")]
    if command_available("ffprobe") {
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=codec_name",
                "-of",
                "csv=p=0",
            ])
            .arg(&output)
            .output()
            .unwrap();
        let codec_name = String::from_utf8_lossy(&probe.stdout).trim().to_string();
        assert_eq!(codec_name, "hevc");
    }
}
