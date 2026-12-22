//! End-to-end tests for the built-in lossless RMLC output.

use super::*;

fn moving_scene(frame: u32) -> Scene {
    let mut scene = Scene::new();
    scene.push(SceneNode::Rect {
        x: frame as f32 * 3.0,
        y: 1.0,
        w: 18.0,
        h: 12.0,
        fill: Color::rgba(200, 50, 25, 128),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    });
    scene.push(SceneNode::Rect {
        x: 2.0,
        y: 4.0,
        w: 8.0,
        h: 9.0,
        fill: Color::rgba(10, 220, 30, 255),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    });
    scene
}

fn expected_frames(width: u32, height: u32, fps: f64, frames: u32) -> Vec<Vec<u8>> {
    let backend = TinySkiaBackend::headless();
    (0..frames)
        .map(|frame| {
            let config = FrameConfig::new(width, height, frame, fps);
            backend
                .render_frame(&moving_scene(frame), &config)
                .unwrap()
                .into_raw()
        })
        .collect()
}

#[test]
fn lossless_pipe_roundtrips_rendered_frames_bit_exactly() {
    let temp = unique_temp_dir("lossless_pipe");
    std::fs::create_dir_all(&temp).unwrap();
    let output = temp.join("clip.rmlc");
    let (width, height, fps, frames) = (33, 17, 10.0, 4);
    let config = PipeConfig::new(width, height, fps, frames, &output)
        .with_codec(VideoCodec::Lossless)
        .with_concurrency(2);

    render_to_video(&TinySkiaBackend::headless(), &config, moving_scene).unwrap();

    let bytes = std::fs::read(&output).unwrap();
    let mut reader = rust_motion_rmlc::LosslessReader::new(std::io::Cursor::new(bytes)).unwrap();
    let header = reader.header();
    assert_eq!((header.width, header.height), (width, height));
    assert_eq!(header.frame_count, frames);
    assert_eq!((header.fps_num, header.fps_den), (10, 1));

    let expected = expected_frames(width, height, fps, frames);
    let mut decoded_types = Vec::new();
    for expected_frame in &expected {
        let decoded = reader.read_frame().unwrap().unwrap();
        decoded_types.push(decoded.frame_type);
        assert_eq!(&decoded.rgba, expected_frame);
        assert_eq!(decoded.crc32, rust_motion_rmlc::crc32(&decoded.rgba));
    }
    assert_eq!(decoded_types[0], rust_motion_rmlc::FrameType::Intra);
    assert!(reader.read_frame().unwrap().is_none());
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn lossless_pipe_rejects_wrong_extension_audio_and_ffmpeg_backend() {
    let temp = unique_temp_dir("lossless_errors");
    std::fs::create_dir_all(&temp).unwrap();
    let backend = TinySkiaBackend::headless();

    let wrong_extension = temp.join("clip.mp4");
    let config =
        PipeConfig::new(16, 16, 10.0, 1, &wrong_extension).with_codec(VideoCodec::Lossless);
    let error = render_to_video(&backend, &config, moving_scene).unwrap_err();
    assert!(error.to_string().contains(".rmlc"), "{error}");
    assert!(!wrong_extension.exists());

    let ffmpeg_backend = temp.join("clip.rmlc");
    let config = PipeConfig::new(16, 16, 10.0, 1, &ffmpeg_backend)
        .with_codec(VideoCodec::Lossless)
        .with_encoder_backend(EncoderBackend::Ffmpeg);
    let error = render_to_video(&backend, &config, moving_scene).unwrap_err();
    assert!(error.to_string().contains("FFmpeg"), "{error}");
    assert!(!ffmpeg_backend.exists());

    let audio_output = temp.join("audio.rmlc");
    let config = PipeConfig::new(16, 16, 10.0, 1, &audio_output)
        .with_codec(VideoCodec::Lossless)
        .with_audio_tracks([crate::scene::AudioTrack::new("sound.wav")]);
    let error = render_to_video(&backend, &config, moving_scene).unwrap_err();
    assert!(error.to_string().contains("audio"), "{error}");
    assert!(!audio_output.exists());

    std::fs::remove_dir_all(temp).unwrap();
}
