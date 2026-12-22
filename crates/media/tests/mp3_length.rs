//! MP3 encoder delay and padding stay in both the decoded samples and the reported duration.

use std::path::Path;

/// `ffmpeg -f lavfi -i sine=440:r=22050:d=0.25 -map_metadata -1 -fflags +bitexact
/// -c:a libmp3lame -b:a 16k`: 5512 source samples in 12 MPEG-2 frames of 576 samples, with a
/// LAME tag that gives the delay and the padding.
const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/lame_mono_22050.mp3"
);
const CODED_SAMPLES: usize = 12 * 576;

#[test]
fn decoded_mp3_keeps_encoder_delay_and_padding() {
    let audio = rust_motion_rasterizer::audio_cache::decode_audio_file(Path::new(FIXTURE)).unwrap();
    assert_eq!(audio.sample_rate, 22050);
    assert_eq!(audio.channel_waveforms.len(), 1);
    assert_eq!(audio.channel_waveforms[0].len(), CODED_SAMPLES);
}

#[test]
fn mp3_metadata_duration_matches_the_decoded_length() {
    let meta = rust_motion_media::get_audio_metadata(FIXTURE, 30.0).unwrap();
    assert_eq!((meta.channels, meta.sample_rate), (1, 22050));
    let expected = CODED_SAMPLES as f64 / 22050.0;
    assert!(
        (meta.duration_in_seconds - expected).abs() < 1e-6,
        "{} != {expected}",
        meta.duration_in_seconds
    );
}
