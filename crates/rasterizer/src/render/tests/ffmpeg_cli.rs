//! Optional FFmpeg backend: argument construction, frame-step source mapping, and end-to-end encodes
//! (GIF, VP9, AV1, ProRes and the FFmpeg stdin sink). Compiled only with the `ffmpeg-cli` feature.

use super::*;

#[test]
fn test_pipe_config_ffmpeg_args() {
    let config = PipeConfig::new(1920, 1080, 30.0, 10, "/tmp/out.mp4");
    let args = build_pipe_ffmpeg_args(&config);
    assert!(
        args.contains(&"rawvideo".to_string()),
        "args should contain rawvideo"
    );
    assert!(
        args.contains(&"1920x1080".to_string()),
        "args should contain resolution"
    );
    assert!(
        args.contains(&"pipe:0".to_string()),
        "args should read from stdin"
    );
    assert!(
        args.contains(&"/tmp/out.mp4".to_string()),
        "args should contain output path"
    );
    assert!(args.contains(&"-an".to_string()));
}

#[test]
fn scaled_pipe_uses_scaled_rawvideo_dimensions() {
    let config = PipeConfig::new(640, 360, 30.0, 2, "/tmp/out.mp4").with_scale(1.5);
    let args = build_pipe_ffmpeg_args(&config);
    assert!(args.contains(&"960x540".to_string()));
    assert_eq!(config.output_dimensions().unwrap(), (960, 540));
}

#[test]
fn test_codec_specific_ffmpeg_args() {
    let cases = [
        (VideoCodec::H264, "out.mp4", "libx264"),
        (VideoCodec::H265, "out.mp4", "libx265"),
        (VideoCodec::Vp9, "out.webm", "libvpx-vp9"),
        (VideoCodec::ProRes, "out.mov", "prores_ks"),
    ];
    for (codec, output, encoder) in cases {
        let config = PipeConfig::new(64, 64, 30.0, 2, output)
            .with_codec(codec)
            .with_hw_accel(HwAccel::Disabled);
        let args = build_pipe_ffmpeg_args(&config);
        assert!(args.contains(&encoder.to_string()), "missing {encoder}");
        assert_eq!(args.last(), Some(&output.to_string()));
    }

    #[cfg(target_os = "macos")]
    {
        let config = PipeConfig::new(64, 64, 30.0, 2, "out.mp4")
            .with_codec(VideoCodec::H264)
            .with_hw_accel(HwAccel::VideoToolbox);
        let args = build_pipe_ffmpeg_args(&config);
        assert!(args.contains(&"h264_videotoolbox".to_string()));

        let config_hevc = PipeConfig::new(64, 64, 30.0, 2, "out.mp4")
            .with_codec(VideoCodec::H265)
            .with_hw_accel(HwAccel::VideoToolbox);
        let args_hevc = build_pipe_ffmpeg_args(&config_hevc);
        assert!(args_hevc.contains(&"hevc_videotoolbox".to_string()));
    }

    let av1 = build_pipe_ffmpeg_args(
        &PipeConfig::new(64, 64, 30.0, 2, "out.webm").with_codec(VideoCodec::Av1),
    );
    assert!(av1
        .iter()
        .any(|arg| arg == "libsvtav1" || arg == "libaom-av1"));

    let gif = build_pipe_ffmpeg_args(
        &PipeConfig::new(64, 64, 30.0, 2, "out.gif").with_codec(VideoCodec::Gif),
    );
    assert!(gif.iter().any(|arg| arg.contains("palettegen")));
    assert!(gif.contains(&"-an".to_string()));
}

#[test]
fn video_frame_step_maps_source_frames_and_output_fps() {
    let config = PipeConfig::new(64, 64, 30.0, 3, "out.gif")
        .with_codec(VideoCodec::Gif)
        .with_frame_start(10)
        .with_frame_step(2);
    let args = build_pipe_ffmpeg_args(&config);
    assert!(args.windows(2).any(|pair| pair == ["-r", "15"]));
    assert!(validate_pipe_config(&config).is_ok());

    let video = PipeConfig::new(64, 64, 30.0, 3, "out.mp4")
        .with_frame_step(2)
        .with_codec(VideoCodec::H264);
    let args = build_pipe_ffmpeg_args(&video);
    assert!(args.windows(2).any(|pair| pair == ["-r", "15"]));
    assert!(validate_pipe_config(&video).is_ok());
}

#[test]
fn frame_step_preserves_sampled_video_duration_for_audio() {
    let config = PipeConfig::new(64, 64, 30.0, 3, "out.mp4")
        .with_codec(VideoCodec::H264)
        .with_frame_step(2)
        .with_audio_tracks([AudioTrack::new("music.wav")]);
    let track = AudioTrack::new("music.wav");

    assert_eq!(active_audio_tracks(&config).len(), 1);
    let filter = build_audio_filter(&config, &[&track]);
    assert!(filter.contains("atrim=duration=0.200000000"));
}

/// The arguments between the rawvideo pipe input and the first `-map`.
fn audio_input_args(config: &PipeConfig) -> Vec<String> {
    let args = build_pipe_ffmpeg_args(config);
    let start = args.iter().position(|arg| arg == "pipe:0").unwrap() + 1;
    let end = args.iter().position(|arg| arg == "-map").unwrap();
    args[start..end].to_vec()
}

#[test]
fn permissive_audio_inputs_are_passed_as_written() {
    let config = PipeConfig::new(64, 64, 30.0, 30, "out.mp4")
        .with_audio_tracks([AudioTrack::new("relative/track.wav")]);
    assert_eq!(audio_input_args(&config), ["-i", "relative/track.wav"]);
}

#[test]
fn sandboxed_audio_inputs_are_restricted_and_canonical() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src = manifest_dir.join("src/../Cargo.toml");
    let config = PipeConfig::new(64, 64, 30.0, 30, "out.mp4")
        .with_audio_tracks([AudioTrack::new(format!("file://{}", src.display()))])
        .with_security_policy(MediaSecurityPolicy::sandboxed([manifest_dir]));

    let args = audio_input_args(&config);
    assert_eq!(
        args[..3],
        ["-protocol_whitelist", "file", "-format_whitelist"]
    );
    let demuxers: Vec<&str> = args[3].split(',').collect();
    for playlist in ["hls", "concat", "dash", "imf", "image2"] {
        assert!(
            !demuxers.contains(&playlist),
            "{playlist} must stay blocked"
        );
    }
    let canonical = manifest_dir.join("Cargo.toml").canonicalize().unwrap();
    assert_eq!(args[4..], ["-i", canonical.to_str().unwrap()]);
}

#[test]
fn audio_inputs_outside_the_sandbox_become_unopenable() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let outside = manifest_dir.join("Cargo.toml").display().to_string();
    let config = PipeConfig::new(64, 64, 30.0, 30, "out.mp4")
        .with_audio_tracks([AudioTrack::new(&outside)])
        .with_security_policy(MediaSecurityPolicy::sandboxed([manifest_dir.join("src")]));

    let args = audio_input_args(&config);
    assert!(!args.contains(&outside));
    assert_eq!(args[args.len() - 2..], ["-i", ""]);
}

#[test]
fn test_gif_pipe_writes_a_real_animation() {
    if !ffmpeg_available() {
        eprintln!("Skipping GIF pipe test: FFmpeg is unavailable");
        return;
    }
    let temp = unique_temp_dir("gif");
    std::fs::create_dir_all(&temp).unwrap();
    let output = temp.join("animation.gif");
    let config = PipeConfig::new(32, 24, 10.0, 2, &output).with_codec(VideoCodec::Gif);
    render_to_video(&TinySkiaBackend::headless(), &config, |frame| {
        solid_scene(Color::rgb((frame * 100) as u8, 20, 30))(frame)
    })
    .unwrap();
    let bytes = std::fs::read(&output).unwrap();
    assert!(bytes.starts_with(b"GIF8"));
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn test_available_video_codecs_write_real_containers() {
    if !ffmpeg_available() {
        eprintln!("Skipping codec pipe test: FFmpeg is unavailable");
        return;
    }
    let temp = unique_temp_dir("codecs");
    std::fs::create_dir_all(&temp).unwrap();
    let av1_encoder = if ffmpeg_has_encoder("libsvtav1") {
        "libsvtav1"
    } else {
        "libaom-av1"
    };
    let cases = [
        (VideoCodec::H264, "h264.mp4", "libx264"),
        (VideoCodec::H265, "h265.mp4", "libx265"),
        (VideoCodec::Vp9, "vp9.webm", "libvpx-vp9"),
        (VideoCodec::Av1, "av1.webm", av1_encoder),
        (VideoCodec::ProRes, "prores.mov", "prores_ks"),
    ];

    for (codec, file_name, encoder) in cases {
        if !ffmpeg_has_encoder(encoder) {
            eprintln!("Skipping {codec:?} pipe test: {encoder} is unavailable");
            continue;
        }
        let output = temp.join(file_name);
        let config = PipeConfig::new(64, 64, 1.0, 1, &output)
            .with_codec(codec)
            .with_concurrency(1)
            .with_quality(35, "fast");
        render_to_video(
            &TinySkiaBackend::headless(),
            &config,
            solid_scene(Color::rgb(40, 80, 120)),
        )
        .unwrap_or_else(|error| panic!("{codec:?} encode failed: {error}"));

        let bytes = std::fs::read(&output).unwrap();
        assert!(!bytes.is_empty(), "{codec:?} output is empty");
        match codec {
            VideoCodec::H264 | VideoCodec::H265 | VideoCodec::ProRes => {
                assert_eq!(&bytes[4..8], b"ftyp", "{codec:?} is not ISO BMFF")
            }
            VideoCodec::Vp9 | VideoCodec::Av1 => {
                assert!(bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]))
            }
            VideoCodec::Gif | VideoCodec::Lossless => unreachable!(),
        }
    }
    std::fs::remove_dir_all(temp).unwrap();
}

#[test]
fn test_audio_filter_args_mix_tracks() {
    let mut first = AudioTrack::new("first.wav");
    first.start_from = 0.25;
    first.timeline_start = 0.5;
    first.volume = 0.75;
    let mut second = AudioTrack::new("second.wav");
    second.looped = true;
    second.playback_rate = 1.25;
    let config =
        PipeConfig::new(1920, 1080, 30.0, 90, "/tmp/out.mp4").with_audio_tracks([first, second]);

    let args = build_pipe_ffmpeg_args(&config);
    let filter_index = args
        .iter()
        .position(|arg| arg == "-filter_complex")
        .unwrap();
    let filter = &args[filter_index + 1];
    assert!(filter.contains("adelay=500:all=1"));
    assert!(filter.contains("atempo=1.250000000"));
    assert!(filter.contains("amix=inputs=2"));
    assert!(args.contains(&"-stream_loop".to_string()));
    assert!(args.contains(&"[aout]".to_string()));
}

#[test]
fn test_audio_filter_trims_against_selected_frame_range() {
    let mut track = AudioTrack::new("track.wav");
    track.start_from = 0.25;
    track.duration = Some(5.0);
    let config = PipeConfig::new(64, 64, 30.0, 30, "out.mp4")
        .with_frame_start(60)
        .with_audio_tracks([track]);
    let args = build_pipe_ffmpeg_args(&config);
    let filter_index = args
        .iter()
        .position(|arg| arg == "-filter_complex")
        .unwrap();
    let filter = &args[filter_index + 1];
    assert!(filter.contains("atrim=start=2.250000000"));
    assert!(filter.contains("atrim=duration=3.000000000"));
    assert!(filter.contains("atrim=duration=1.000000000"));
    assert!(!filter.contains("adelay="));
}

#[test]
fn test_audio_volume_keyframes_use_trimmed_composition_timeline() {
    let mut track = AudioTrack::new("track.wav");
    track.timeline_start = 5.0;
    track.volume = 0.5;
    track.volume_keyframes = vec![(5.0, 0.0), (7.0, 1.0), (9.0, 0.4)];
    let config = PipeConfig::new(64, 64, 30.0, 300, "out.mp4").with_audio_tracks([track]);
    let args = build_pipe_ffmpeg_args(&config);
    let filter_index = args
        .iter()
        .position(|arg| arg == "-filter_complex")
        .unwrap();
    let filter = &args[filter_index + 1];

    assert!(filter.contains("volume='if(lt(t,0.000000),0.000000,if(lt(t,2.000000)"));
    assert!(filter.contains("(t-(0.000000))/2.000000"));
    assert!(filter.contains("lt(t,4.000000)"));
    assert!(filter.contains("adelay=5000:all=1"));
}

#[test]
fn test_partial_audio_range_rebases_keyframes_and_keeps_prior_envelope() {
    let mut track = AudioTrack::new("track.wav");
    track.timeline_start = 5.0;
    track.volume_keyframes = vec![(5.0, 0.0), (7.0, 1.0), (9.0, 0.4)];
    let config = PipeConfig::new(64, 64, 30.0, 90, "out.mp4")
        .with_frame_start(180)
        .with_audio_tracks([track]);
    let args = build_pipe_ffmpeg_args(&config);
    let filter_index = args
        .iter()
        .position(|arg| arg == "-filter_complex")
        .unwrap();
    let filter = &args[filter_index + 1];

    assert!(filter.contains("atrim=start=1.000000000"));
    assert!(filter.contains("volume='if(lt(t,-1.000000),0.000000,if(lt(t,1.000000)"));
    assert!(filter.contains("(t-(-1.000000))/2.000000"));
    assert!(filter.contains("lt(t,3.000000)"));
    assert!(!filter.contains("adelay="));
}

#[test]
fn streaming_progress_reports_the_sampled_source_frame() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let captured_frames = Arc::clone(&frames);
    let control = RenderControl::new().with_progress(move |progress| {
        captured_frames.lock().unwrap().push(progress.frame);
    });
    let mut output = Vec::new();
    let mut sink = FfmpegFrameSink {
        control: &control,
        started: Instant::now(),
        input_width: 1,
        input_height: 1,
        output_width: 1,
        output_height: 1,
        total: 2,
        start_frame: 10,
        frame_step: 3,
        stdin: &mut output,
    };

    sink.consume(1, &[0, 0, 0, 255]).unwrap();

    assert_eq!(*frames.lock().unwrap(), vec![13]);
    assert_eq!(output, vec![0, 0, 0, 255]);
}
