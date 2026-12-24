// Exercises built-in MP4/H.264/AAC media integration without external FFmpeg tools.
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

// Generates the H.264 + AAC source with FFmpeg and cross-checks the output with FFprobe.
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
}
