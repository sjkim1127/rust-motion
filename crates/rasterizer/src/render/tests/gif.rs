//! End-to-end tests for the built-in animated GIF output.

use std::io::BufReader;

use image::codecs::gif::GifDecoder;
use image::AnimationDecoder;

use super::lossless::{expected_frames, moving_scene};
use super::*;

/// Each shown picture as RGB with its delay in milliseconds.
fn shown(path: &Path) -> ((u32, u32), Vec<(Vec<u8>, u32)>) {
    let file = BufReader::new(std::fs::File::open(path).unwrap());
    let frames = GifDecoder::new(file)
        .unwrap()
        .into_frames()
        .collect_frames()
        .unwrap();
    let size = frames[0].buffer().dimensions();
    let shown = frames
        .iter()
        .map(|frame| {
            let (numerator, denominator) = frame.delay().numer_denom_ms();
            (rgb(frame.buffer()), numerator / denominator)
        })
        .collect();
    (size, shown)
}

fn rgb(rgba: &[u8]) -> Vec<u8> {
    rgba.chunks(4)
        .flat_map(|pixel| &pixel[..3])
        .copied()
        .collect()
}

#[test]
fn gif_pipe_shows_the_rendered_frames() {
    let temp = unique_temp_dir("gif_pipe");
    std::fs::create_dir_all(&temp).unwrap();
    let output = temp.join("clip.gif");
    // Odd dimensions are fine for a GIF, unlike for the video codecs.
    let (width, height, fps, frames) = (33, 17, 10.0, 4);
    let config = PipeConfig::new(width, height, fps, frames, &output)
        .with_codec(VideoCodec::Gif)
        .with_concurrency(2);

    render_to_video(&TinySkiaBackend::headless(), &config, moving_scene).unwrap();

    let (size, shown) = shown(&output);
    assert_eq!(size, (width, height));
    let expected: Vec<(Vec<u8>, u32)> = expected_frames(width, height, fps, frames)
        .iter()
        .map(|frame| (rgb(frame), 100))
        .collect();
    assert_eq!(shown, expected);
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn gif_pipe_follows_the_frame_step_and_scale() {
    let temp = unique_temp_dir("gif_step");
    std::fs::create_dir_all(&temp).unwrap();
    let output = temp.join("clip.gif");
    // Frames 0, 3 and 6 of a 30 fps timeline: 10 images per second.
    let config = PipeConfig::new(32, 20, 30.0, 3, &output)
        .with_codec(VideoCodec::Gif)
        .with_frame_step(3)
        .with_scale(0.5);

    render_to_video(&TinySkiaBackend::headless(), &config, moving_scene).unwrap();

    let (size, shown) = shown(&output);
    assert_eq!(size, (16, 10));
    let delays: Vec<u32> = shown.iter().map(|&(_, delay)| delay).collect();
    assert_eq!(delays, [100, 100, 100]);
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn gif_pipe_rejects_wrong_extension_and_audio() {
    let temp = unique_temp_dir("gif_errors");
    std::fs::create_dir_all(&temp).unwrap();
    let backend = TinySkiaBackend::headless();

    let wrong_extension = temp.join("clip.mp4");
    let config = PipeConfig::new(16, 16, 10.0, 1, &wrong_extension).with_codec(VideoCodec::Gif);
    let error = render_to_video(&backend, &config, moving_scene).unwrap_err();
    assert!(error.to_string().contains(".gif"), "{error}");
    assert!(!wrong_extension.exists());

    let audio_output = temp.join("audio.gif");
    let config = PipeConfig::new(16, 16, 10.0, 1, &audio_output)
        .with_codec(VideoCodec::Gif)
        .with_audio_tracks([crate::scene::AudioTrack::new("sound.wav")]);
    let error = render_to_video(&backend, &config, moving_scene).unwrap_err();
    assert!(error.to_string().contains("audio"), "{error}");
    assert!(!audio_output.exists());

    std::fs::remove_dir_all(temp).unwrap();
}
