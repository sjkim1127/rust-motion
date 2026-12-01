//! End-to-end encodes through the built-in encoder: containers, cancellation and failure handling.

use super::*;

#[test]
fn test_cancelled_and_timed_out_render_stop_before_encoding() {
    let temp = unique_temp_dir("control");
    std::fs::create_dir_all(&temp).unwrap();
    let cancelled_output = temp.join("cancelled.mp4");
    let cancelled_control = RenderControl::new();
    cancelled_control.cancellation_token().cancel();
    let cancelled =
        PipeConfig::new(32, 24, 30.0, 2, &cancelled_output).with_control(cancelled_control);
    let error = render_to_video(
        &TinySkiaBackend::headless(),
        &cancelled,
        solid_scene(Color::rgb(1, 2, 3)),
    )
    .unwrap_err();
    assert!(matches!(error, RasterError::Cancelled));
    assert!(!cancelled_output.exists());

    let timeout_output = temp.join("timeout.mp4");
    let timed_out = PipeConfig::new(32, 24, 30.0, 2, &timeout_output)
        .with_control(RenderControl::new().with_timeout(Duration::ZERO));
    let error = render_to_video(
        &TinySkiaBackend::headless(),
        &timed_out,
        solid_scene(Color::rgb(1, 2, 3)),
    )
    .unwrap_err();
    assert!(matches!(error, RasterError::Timeout));
    assert!(!timeout_output.exists());

    let mid_render_output = temp.join("mid-render-cancelled.mp4");
    let cancellation = RenderCancellationToken::default();
    let callback_cancellation = cancellation.clone();
    let mid_render_control = RenderControl::new()
        .with_cancellation(cancellation)
        .with_progress(move |progress| {
            if progress.completed_frames == 1 {
                callback_cancellation.cancel();
            }
        });
    let mid_render =
        PipeConfig::new(32, 24, 30.0, 30, &mid_render_output).with_control(mid_render_control);
    let error = render_to_video(
        &TinySkiaBackend::headless(),
        &mid_render,
        solid_scene(Color::rgb(1, 2, 3)),
    )
    .unwrap_err();
    assert!(matches!(error, RasterError::Cancelled));
    assert!(!mid_render_output.exists());

    let preserved_output = temp.join("preserved.mp4");
    std::fs::write(&preserved_output, b"existing valid output").unwrap();
    let preserved_control = RenderControl::new();
    preserved_control.cancellation_token().cancel();
    let preserved =
        PipeConfig::new(32, 24, 30.0, 2, &preserved_output).with_control(preserved_control);
    let error = render_to_video(
        &TinySkiaBackend::headless(),
        &preserved,
        solid_scene(Color::rgb(1, 2, 3)),
    )
    .unwrap_err();
    assert!(matches!(error, RasterError::Cancelled));
    assert_eq!(
        std::fs::read(&preserved_output).unwrap(),
        b"existing valid output"
    );
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn failed_render_preserves_existing_output() {
    let temp = unique_temp_dir("preserve_output");
    std::fs::create_dir_all(&temp).unwrap();
    let output = temp.join("existing.mp4");
    let original = b"existing output must survive";
    std::fs::write(&output, original).unwrap();
    let config = PipeConfig::new(32, 24, 30.0, 3, &output).with_concurrency(1);

    let error = render_to_video_fallible(&TinySkiaBackend::headless(), &config, |frame| {
        if frame == 1 {
            Err(RasterError::Scene("intentional frame failure".into()))
        } else {
            Ok(solid_scene(Color::rgb(10, 20, 30))(frame))
        }
    })
    .unwrap_err();

    assert!(matches!(error, RasterError::Frame { frame: 1, .. }));
    assert_eq!(std::fs::read(&output).unwrap(), original);
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn native_h264_streaming_pipe_renders_valid_faststart_mp4_without_ffmpeg() {
    let temp = unique_temp_dir("native_h264_mp4");
    std::fs::create_dir_all(&temp).unwrap();
    let output = temp.join("native.mp4");
    let config = PipeConfig::new(160, 96, 24.0, 12, &output)
        .with_encoder_backend(EncoderBackend::Native)
        .with_quality(22, "fast")
        .with_concurrency(2);

    render_to_video(&TinySkiaBackend::headless(), &config, |frame| {
        let mut scene = Scene::new();
        scene.push(SceneNode::Rect {
            x: 0.0,
            y: 0.0,
            w: 160.0,
            h: 96.0,
            fill: Color::rgb(16, 28, 48),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        });
        scene.push(SceneNode::Rect {
            x: 12.0 + frame as f32 * 8.0,
            y: 24.0,
            w: 40.0,
            h: 40.0,
            fill: Color::rgb(230, 110, 40),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 6.0,
        });
        scene
    })
    .unwrap();

    let bytes = std::fs::read(&output).unwrap();
    assert_eq!(&bytes[4..8], b"ftyp");
    let moov_pos = bytes
        .windows(4)
        .position(|w| w == b"moov")
        .expect("missing moov");
    let mdat_pos = bytes
        .windows(4)
        .position(|w| w == b"mdat")
        .expect("missing mdat");
    assert!(moov_pos < mdat_pos, "expected faststart moov before mdat");
    assert!(bytes.windows(4).any(|w| w == b"colr"));
    assert!(bytes.windows(4).any(|w| w == b"nclx"));
    assert!(bytes.windows(4).any(|w| w == b"avcC"));

    #[cfg(feature = "ffmpeg-cli")]
    if ffmpeg_available() {
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name,width,height,nb_frames,color_primaries",
                "-of",
                "default=noprint_wrappers=1",
            ])
            .arg(&output)
            .output()
            .unwrap();
        assert!(probe.status.success());
        let probe_text = String::from_utf8_lossy(&probe.stdout);
        assert!(probe_text.contains("codec_name=h264"), "{probe_text}");
        assert!(probe_text.contains("width=160"), "{probe_text}");
        assert!(probe_text.contains("height=96"), "{probe_text}");
        assert!(probe_text.contains("nb_frames=12"), "{probe_text}");
        assert!(probe_text.contains("color_primaries=bt709"), "{probe_text}");

        let decode = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&output)
            .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
            .output()
            .unwrap();
        assert!(
            decode.status.success(),
            "ffmpeg decode failed: {}",
            String::from_utf8_lossy(&decode.stderr)
        );
        assert_eq!(decode.stdout.len(), 12 * 160 * 96 * 3);
    }

    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn native_h264_respects_cancellation_and_rejects_unsupported_inputs() {
    let temp = unique_temp_dir("native_h264_errors");
    std::fs::create_dir_all(&temp).unwrap();

    let cancelled_out = temp.join("cancelled.mp4");
    let control = RenderControl::new();
    control.cancellation_token().cancel();
    let cfg = PipeConfig::new(64, 64, 30.0, 4, &cancelled_out)
        .with_encoder_backend(EncoderBackend::Native)
        .with_control(control);
    let err = render_to_video(
        &TinySkiaBackend::headless(),
        &cfg,
        solid_scene(Color::rgb(1, 2, 3)),
    )
    .unwrap_err();
    assert!(matches!(err, RasterError::Cancelled));
    assert!(!cancelled_out.exists());

    let vp9_out = temp.join("unsupported.webm");
    let cfg_vp9 = PipeConfig::new(64, 64, 30.0, 2, &vp9_out)
        .with_encoder_backend(EncoderBackend::Native)
        .with_codec(VideoCodec::Vp9);
    let err = render_to_video(
        &TinySkiaBackend::headless(),
        &cfg_vp9,
        solid_scene(Color::rgb(1, 2, 3)),
    )
    .unwrap_err();
    assert!(matches!(err, RasterError::ImageEncode(_)));
    assert!(!vp9_out.exists());

    let dummy_wav = temp.join("dummy.wav");
    std::fs::write(&dummy_wav, b"RIFF").unwrap();
    let audio_out = temp.join("audio.mp4");
    let cfg_audio = PipeConfig::new(64, 64, 30.0, 2, &audio_out)
        .with_encoder_backend(EncoderBackend::Native)
        .with_security_policy(crate::security::MediaSecurityPolicy::Permissive)
        .with_audio_tracks([AudioTrack::new(dummy_wav.to_string_lossy().into_owned())]);
    let err = render_to_video(
        &TinySkiaBackend::headless(),
        &cfg_audio,
        solid_scene(Color::rgb(1, 2, 3)),
    )
    .unwrap_err();
    assert!(
        matches!(err, RasterError::ImageEncode(_)),
        "expected ImageEncode for audio tracks with native encoder, got {err:?}"
    );
    assert!(!audio_out.exists());

    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn native_mp4_mixes_and_encodes_audio_tracks_without_ffmpeg() {
    let temp = unique_temp_dir("native_av_mux");
    std::fs::create_dir_all(&temp).unwrap();

    let wav_path = temp.join("tone.wav");
    write_stereo_sine_wav(&wav_path, 48_000, 1.0, 440.0);

    let out_mp4 = temp.join("av_native.mp4");
    let audio_track = AudioTrack::new(wav_path.to_string_lossy().into_owned())
        .with_volume_keyframes([(0.0, 0.4), (0.5, 1.0)]);
    let cfg = PipeConfig::new(128, 96, 24.0, 12, &out_mp4)
        .with_encoder_backend(EncoderBackend::Native)
        .with_security_policy(crate::security::MediaSecurityPolicy::Permissive)
        .with_audio_tracks([audio_track]);

    render_to_video(
        &TinySkiaBackend::headless(),
        &cfg,
        solid_scene(Color::rgb(30, 140, 220)),
    )
    .unwrap();

    let meta = rust_motion_media_container::probe_isobmff_path(&out_mp4).unwrap();
    assert_eq!(meta.video_streams.len(), 1);
    assert_eq!(meta.audio_streams.len(), 1);
    assert_eq!(
        meta.audio_streams[0].codec,
        rust_motion_media_core::AudioCodecId::Aac
    );
    assert_eq!(meta.audio_streams[0].sample_rate, 48_000);
    assert_eq!(meta.audio_streams[0].channels, 2);

    // Decode the muxed AAC with the pure-Rust symphonia decoder: the mix must be audible.
    let rms = decode_mp4_audio_rms(&out_mp4);
    assert!(rms > 0.05, "expected audible mixed audio, RMS = {rms}");

    #[cfg(feature = "ffmpeg-cli")]
    if ffmpeg_available() {
        let dec = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&out_mp4)
            .args(["-vn", "-f", "f32le", "-acodec", "pcm_f32le", "-"])
            .output()
            .unwrap();
        assert!(
            dec.status.success(),
            "ffmpeg failed to decode native MP4 AAC track: {}",
            String::from_utf8_lossy(&dec.stderr)
        );
        let rms: f64 = dec
            .stdout
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| {
                let s = f64::from(f32::from_le_bytes(*b));
                s * s
            })
            .sum::<f64>()
            / ((dec.stdout.len() / 4).max(1) as f64);
        assert!(rms.sqrt() > 0.05, "expected audible mixed audio RMS > 0.05");
    }

    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn native_audio_mixer_applies_delay_loop_and_additive_mixing() {
    let temp = unique_temp_dir("native_audio_mix_units");
    std::fs::create_dir_all(&temp).unwrap();
    let wav_a = temp.join("a.wav");
    write_stereo_sine_wav(&wav_a, 44_100, 0.25, 440.0);

    let mut delayed = AudioTrack::new(wav_a.to_string_lossy().into_owned());
    delayed.timeline_start = 0.25;
    delayed.looped = true;
    let cfg = PipeConfig::new(64, 64, 10.0, 6, temp.join("unused.mp4"))
        .with_security_policy(crate::security::MediaSecurityPolicy::Permissive)
        .with_audio_tracks([delayed]);

    let pcm = super::super::audio::mix_audio_tracks_pcm(&cfg, 48_000).unwrap();
    let total_frames = pcm.len() / 2;
    assert_eq!(total_frames, 28_800); // 0.6s @ 48 kHz

    // First 0.20s (before timeline_start = 0.25s) must be silent.
    let pre_peak = pcm[0..9_600 * 2]
        .iter()
        .map(|s| s.abs())
        .fold(0.0f32, f32::max);
    assert_eq!(pre_peak, 0.0);

    // At 0.52s (inside looped repeat after 0.25s + 0.25s), must still be audible.
    let tail_peak = pcm[24_000 * 2..28_800 * 2]
        .iter()
        .map(|s| s.abs())
        .fold(0.0f32, f32::max);
    assert!(
        tail_peak > 0.2,
        "expected looped tail audio, got {tail_peak}"
    );

    std::fs::remove_dir_all(temp).unwrap();
}

fn write_stereo_sine_wav(
    path: &std::path::Path,
    sample_rate: u32,
    duration_secs: f64,
    freq_hz: f64,
) {
    let num_frames = (f64::from(sample_rate) * duration_secs).round() as u32;
    let data_bytes = num_frames * 4; // 2 channels * 16-bit
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for n in 0..num_frames {
        let s = (2.0 * std::f64::consts::PI * freq_hz * f64::from(n) / f64::from(sample_rate))
            .sin()
            * 0.5;
        let q = (s * 32767.0).round() as i16;
        wav.extend_from_slice(&q.to_le_bytes());
        wav.extend_from_slice(&q.to_le_bytes());
    }
    std::fs::write(path, wav).unwrap();
}

/// RMS of all samples of the first audio track of an MP4, decoded with symphonia.
fn decode_mp4_audio_rms(path: &Path) -> f64 {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let file = std::fs::File::open(path).unwrap();
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp4");
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .unwrap();
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|track| track.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)
        .expect("audio track")
        .clone();
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .unwrap();
    let (mut sum, mut count) = (0.0f64, 0usize);
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != track.id {
            continue;
        }
        let decoded = decoder.decode(&packet).unwrap();
        let mut samples = SampleBuffer::<f32>::new(decoded.capacity() as u64, *decoded.spec());
        samples.copy_interleaved_ref(decoded);
        for sample in samples.samples() {
            sum += f64::from(*sample) * f64::from(*sample);
        }
        count += samples.samples().len();
    }
    (sum / count.max(1) as f64).sqrt()
}

#[test]
fn pure_rust_aac_encoder_emits_ordered_access_units_without_platform_encoders() {
    use crate::render::native_h264::encode_pure_rust_aac;

    let sample_rate = NATIVE_AUDIO_SAMPLE_RATE as usize;
    let frames = sample_rate; // one second
    let mut pcm = Vec::with_capacity(frames * 2);
    for n in 0..frames {
        let sample =
            (2.0 * std::f32::consts::PI * 440.0 * n as f32 / sample_rate as f32).sin() * 0.5;
        pcm.push(sample);
        pcm.push(sample);
    }
    let (config, packets) = encode_pure_rust_aac(&pcm).unwrap();
    assert_eq!(config.len(), 2, "AudioSpecificConfig");
    assert!(packets.len() >= frames / 1024);
    assert!(packets
        .iter()
        .all(|packet| packet.stream_index == 1 && packet.is_keyframe));
    assert!(packets
        .windows(2)
        .all(|pair| pair[1].pts == pair[0].pts + 1024));
}
