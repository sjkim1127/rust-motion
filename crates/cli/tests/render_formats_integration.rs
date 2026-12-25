use rust_motion_cli::{
    execute_render_command, RenderBackend, RenderCodec, RenderRequest, ValidationError,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_temp_dir() -> PathBuf {
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock before Unix epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "rust_motion_cli_formats_{}_{}_{}",
        std::process::id(),
        nonce,
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    ))
}

fn request(output: &Path, codec: RenderCodec) -> RenderRequest {
    RenderRequest {
        composition: Some("HelloWorld".into()),
        script: None,
        props: None,
        output: output.to_path_buf(),
        audio: Vec::new(),
        width: 65,
        height: 49,
        scale: 1.0,
        fps: 30.0,
        duration: 20,
        backend: RenderBackend::Native,
        codec,
        frame_start: 7,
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
    }
}

#[tokio::test]
async fn still_formats_render_the_selected_frame_end_to_end() {
    let temp = unique_temp_dir();
    std::fs::create_dir_all(&temp).unwrap();
    for (codec, file_name) in [
        (RenderCodec::Png, "still.png"),
        (RenderCodec::Jpeg, "still.jpg"),
        (RenderCodec::Webp, "still.webp"),
    ] {
        let output = temp.join(file_name);
        execute_render_command(&request(&output, codec))
            .await
            .unwrap_or_else(|error| panic!("{codec:?} still render failed: {error}"));
        let bytes = std::fs::read(&output).expect("output image must exist");
        match codec {
            RenderCodec::Png => assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n")),
            RenderCodec::Jpeg => assert!(bytes.starts_with(&[0xff, 0xd8, 0xff])),
            RenderCodec::Webp => {
                assert!(bytes.starts_with(b"RIFF"));
                assert_eq!(bytes.get(8..12), Some(b"WEBP".as_slice()));
            }
            _ => unreachable!(),
        }
    }
    std::fs::remove_dir_all(temp).unwrap();
}

#[tokio::test]
async fn lossless_rmlc_renders_odd_dimensions_end_to_end() {
    let temp = unique_temp_dir();
    std::fs::create_dir_all(&temp).unwrap();
    let output = temp.join("clip.rmlc");
    let mut lossless = request(&output, RenderCodec::Lossless);
    lossless.width = 33;
    lossless.height = 17;
    lossless.duration = 3;
    lossless.frame_start = 0;
    lossless.frame_end = Some(2);
    execute_render_command(&lossless).await.unwrap();
    let bytes = std::fs::read(&output).expect("lossless output must exist");
    let mut reader =
        rust_motion_rmlc::LosslessReader::new(std::io::Cursor::new(bytes.clone())).unwrap();
    let header = reader.header();
    assert_eq!((header.width, header.height), (33, 17));
    assert_eq!(header.frame_count, 3);
    let mut frames = 0;
    while let Some(frame) = reader.read_frame().unwrap() {
        assert_eq!(frame.rgba.len(), 33 * 17 * 4);
        assert_eq!(frame.crc32, rust_motion_rmlc::crc32(&frame.rgba));
        frames += 1;
    }
    assert_eq!(frames, 3);
    // A second encode of the same request is deterministic.
    let second = temp.join("clip2.rmlc");
    lossless.output = second.clone();
    execute_render_command(&lossless).await.unwrap();
    assert_eq!(std::fs::read(&second).unwrap(), bytes);
    std::fs::remove_dir_all(temp).unwrap();
}

#[tokio::test]
async fn lossless_rmlc_rejects_scene_audio_that_starts_after_the_first_frame() {
    let temp = unique_temp_dir();
    std::fs::create_dir_all(&temp).unwrap();
    let script = temp.join("late_audio.rhai");
    std::fs::write(
        &script,
        r#"
            fn render(ctx, props) {
                let output = scene();
                if ctx.frame >= 2 {
                    output.audio("late.wav", 0.0, 0.0, 0.0, 1.0, 1.0, false);
                }
                output
            }
        "#,
    )
    .unwrap();
    let output = temp.join("clip.rmlc");
    let mut lossless = request(&output, RenderCodec::Lossless);
    lossless.composition = None;
    lossless.script = Some(script);
    lossless.duration = 4;
    lossless.frame_start = 0;

    let error = execute_render_command(&lossless).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("does not support audio tracks"),
        "{error:#}"
    );
    assert!(!output.exists());
    std::fs::remove_dir_all(temp).unwrap();
}

#[tokio::test]
async fn gif_leaves_out_the_audio_of_a_composition() {
    let temp = unique_temp_dir();
    std::fs::create_dir_all(&temp).unwrap();
    // Audio from the first frame on, and audio that starts later.
    for (name, from) in [("from_start", 0), ("late", 2)] {
        let script = temp.join(format!("{name}.rhai"));
        std::fs::write(
            &script,
            format!(
                r#"
                    fn render(ctx, props) {{
                        let output = scene();
                        if ctx.frame >= {from} {{
                            output.audio("{name}.wav", 0.0, 0.0, 0.0, 1.0, 1.0, false);
                        }}
                        output
                    }}
                "#
            ),
        )
        .unwrap();
        let output = temp.join(format!("{name}.gif"));
        let mut gif = request(&output, RenderCodec::Gif);
        gif.composition = None;
        gif.script = Some(script);
        gif.duration = 4;
        gif.frame_start = 0;

        execute_render_command(&gif).await.unwrap();

        assert!(std::fs::read(&output).unwrap().starts_with(b"GIF89a"));
    }
    std::fs::remove_dir_all(temp).unwrap();
}

#[tokio::test]
async fn invalid_range_extension_timeout_and_audio_fail_before_rendering() {
    let temp = unique_temp_dir();
    std::fs::create_dir_all(&temp).unwrap();

    let mut invalid_range = request(&temp.join("range.png"), RenderCodec::Png);
    invalid_range.frame_start = 10;
    invalid_range.frame_end = Some(9);
    let error = execute_render_command(&invalid_range).await.unwrap_err();
    assert!(matches!(
        error.downcast_ref::<ValidationError>(),
        Some(ValidationError::InvalidFrameRange { .. })
    ));

    let wrong_extension = request(&temp.join("wrong.mp4"), RenderCodec::Png);
    let error = execute_render_command(&wrong_extension).await.unwrap_err();
    assert!(matches!(
        error.downcast_ref::<ValidationError>(),
        Some(ValidationError::InvalidOutputExtension { .. })
    ));

    let mut timeout = request(&temp.join("timeout.png"), RenderCodec::Png);
    timeout.timeout_seconds = Some(0);
    let error = execute_render_command(&timeout).await.unwrap_err();
    assert_eq!(
        error.downcast_ref::<ValidationError>(),
        Some(&ValidationError::InvalidTimeout)
    );

    let mut gif_audio = request(&temp.join("audio.gif"), RenderCodec::Gif);
    gif_audio.audio.push(temp.join("missing.wav"));
    let error = execute_render_command(&gif_audio).await.unwrap_err();
    assert!(matches!(
        error.downcast_ref::<ValidationError>(),
        Some(ValidationError::AudioNotSupported(_))
    ));

    let wrong_lossless_extension = request(&temp.join("wrong.mp4"), RenderCodec::Lossless);
    let error = execute_render_command(&wrong_lossless_extension)
        .await
        .unwrap_err();
    assert!(matches!(
        error.downcast_ref::<ValidationError>(),
        Some(ValidationError::InvalidOutputExtension { .. })
    ));

    let mut lossless_audio = request(&temp.join("audio.rmlc"), RenderCodec::Lossless);
    lossless_audio.audio.push(temp.join("missing.wav"));
    let error = execute_render_command(&lossless_audio).await.unwrap_err();
    assert!(matches!(
        error.downcast_ref::<ValidationError>(),
        Some(ValidationError::AudioNotSupported(_))
    ));

    let mut invalid_crf = request(&temp.join("quality.mp4"), RenderCodec::H264);
    invalid_crf.width = 64;
    invalid_crf.height = 48;
    invalid_crf.crf = 52;
    let error = execute_render_command(&invalid_crf).await.unwrap_err();
    assert!(matches!(
        error.downcast_ref::<ValidationError>(),
        Some(ValidationError::InvalidCrf { .. })
    ));

    let mut invalid_preset = request(&temp.join("preset.mp4"), RenderCodec::H264);
    invalid_preset.width = 64;
    invalid_preset.height = 48;
    invalid_preset.preset = "instant".into();
    let error = execute_render_command(&invalid_preset).await.unwrap_err();
    assert_eq!(
        error.downcast_ref::<ValidationError>(),
        Some(&ValidationError::InvalidPreset("instant".into()))
    );

    assert_eq!(std::fs::read_dir(&temp).unwrap().count(), 0);
    std::fs::remove_dir_all(temp).unwrap();
}
