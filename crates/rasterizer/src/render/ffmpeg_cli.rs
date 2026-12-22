//! Optional FFmpeg CLI backend (`ffmpeg-cli` feature): command-line construction, the stdin
//! frame sink, process management and the audio filter graph (volume envelopes, trimming, mixing).

use super::*;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Build FFmpeg arguments for rawvideo stdin pipe and the selected codec.
pub fn build_pipe_ffmpeg_args(config: &PipeConfig) -> Vec<String> {
    let (width, height) = config
        .output_dimensions()
        .unwrap_or((config.width, config.height));
    let mut args = vec![
        "-y".into(), // overwrite output
        "-loglevel".into(),
        "error".into(),
        "-f".into(),
        "rawvideo".into(), // input format
        "-pix_fmt".into(),
        "rgba".into(), // pixel format
        "-s".into(),
        format!("{}x{}", width, height),
        "-r".into(),
        format!("{}", config.fps / config.frame_step as f64),
        "-i".into(),
        "pipe:0".into(), // read from stdin
    ];

    let audio_tracks = active_audio_tracks(config);
    for track in &audio_tracks {
        if track.looped {
            args.extend(["-stream_loop".into(), "-1".into()]);
        }
        push_audio_input(&mut args, &config.security_policy, &track.src);
    }

    if config.codec == VideoCodec::Gif {
        args.extend([
            "-filter_complex".into(),
            "[0:v]split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse[gif]".into(),
            "-map".into(),
            "[gif]".into(),
            "-an".into(),
        ]);
    } else {
        args.extend(["-map".into(), "0:v:0".into()]);
        if audio_tracks.is_empty() {
            args.push("-an".into());
        } else {
            let audio_codec = match config.codec {
                VideoCodec::Vp9 | VideoCodec::Av1 => "libopus",
                VideoCodec::ProRes => "pcm_s16le",
                VideoCodec::H264 | VideoCodec::H265 => "aac",
                VideoCodec::Gif | VideoCodec::Lossless => unreachable!(),
            };
            args.extend([
                "-filter_complex".into(),
                build_audio_filter(config, &audio_tracks),
                "-map".into(),
                "[aout]".into(),
                "-c:a".into(),
                audio_codec.into(),
            ]);
            if audio_codec != "pcm_s16le" {
                args.extend(["-b:a".into(), "192k".into()]);
            }
        }
    }

    let effective_hw = match config.hw_accel {
        HwAccel::Auto => {
            if cfg!(target_os = "macos") {
                HwAccel::VideoToolbox
            } else {
                HwAccel::Disabled
            }
        }
        other => other,
    };

    let auto_bitrate = {
        let pixels = (width as u64) * (height as u64);
        if pixels >= 3840 * 2160 {
            "30M"
        } else if pixels >= 1920 * 1080 {
            "10M"
        } else {
            "4M"
        }
    };

    match config.codec {
        VideoCodec::H264 => match effective_hw {
            HwAccel::VideoToolbox => args.extend([
                "-c:v".into(),
                "h264_videotoolbox".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
                "-b:v".into(),
                auto_bitrate.into(),
                "-movflags".into(),
                "+faststart".into(),
            ]),
            HwAccel::Nvenc => args.extend([
                "-c:v".into(),
                "h264_nvenc".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
                "-cq".into(),
                config.crf.to_string(),
                "-preset".into(),
                "p4".into(),
                "-movflags".into(),
                "+faststart".into(),
            ]),
            _ => args.extend([
                "-c:v".into(),
                "libx264".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
                "-crf".into(),
                config.crf.to_string(),
                "-preset".into(),
                config.preset.clone(),
                "-movflags".into(),
                "+faststart".into(),
            ]),
        },
        VideoCodec::H265 => match effective_hw {
            HwAccel::VideoToolbox => args.extend([
                "-c:v".into(),
                "hevc_videotoolbox".into(),
                "-tag:v".into(),
                "hvc1".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
                "-b:v".into(),
                auto_bitrate.into(),
                "-movflags".into(),
                "+faststart".into(),
            ]),
            HwAccel::Nvenc => args.extend([
                "-c:v".into(),
                "hevc_nvenc".into(),
                "-tag:v".into(),
                "hvc1".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
                "-cq".into(),
                config.crf.to_string(),
                "-preset".into(),
                "p4".into(),
                "-movflags".into(),
                "+faststart".into(),
            ]),
            _ => args.extend([
                "-c:v".into(),
                "libx265".into(),
                "-tag:v".into(),
                "hvc1".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
                "-crf".into(),
                config.crf.to_string(),
                "-preset".into(),
                config.preset.clone(),
                "-movflags".into(),
                "+faststart".into(),
            ]),
        },
        VideoCodec::Vp9 => args.extend([
            "-c:v".into(),
            "libvpx-vp9".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            "-crf".into(),
            config.crf.min(63).to_string(),
            "-b:v".into(),
            "0".into(),
        ]),
        VideoCodec::Av1 => {
            if ffmpeg_has_encoder("libsvtav1") {
                args.extend([
                    "-c:v".into(),
                    "libsvtav1".into(),
                    "-pix_fmt".into(),
                    "yuv420p".into(),
                    "-crf".into(),
                    config.crf.min(63).to_string(),
                    "-preset".into(),
                    "8".into(),
                ]);
            } else {
                args.extend([
                    "-c:v".into(),
                    "libaom-av1".into(),
                    "-pix_fmt".into(),
                    "yuv420p".into(),
                    "-crf".into(),
                    config.crf.min(63).to_string(),
                    "-b:v".into(),
                    "0".into(),
                    "-cpu-used".into(),
                    "6".into(),
                ]);
            }
        }
        VideoCodec::ProRes => args.extend([
            "-c:v".into(),
            "prores_ks".into(),
            "-profile:v".into(),
            "3".into(),
            "-pix_fmt".into(),
            "yuv422p10le".into(),
        ]),
        VideoCodec::Gif => {}
        VideoCodec::Lossless => unreachable!(
            "the built-in lossless RMLC codec is never routed through the FFmpeg backend"
        ),
    }
    args.extend([
        "-t".into(),
        format!(
            "{:.9}",
            config.duration_in_frames as f64 / (config.fps / config.frame_step as f64)
        ),
        config.output.to_string_lossy().to_string(),
    ]);
    args
}

/// Append the `-i` argument for an audio track.
///
/// A sandboxed track is passed as the path the policy validated, not as written
/// in the scene. A track the policy refuses becomes an empty input, which FFmpeg
/// cannot open.
fn push_audio_input(args: &mut Vec<String>, policy: &MediaSecurityPolicy, src: &str) {
    if matches!(policy, MediaSecurityPolicy::Permissive) {
        args.extend(["-i".into(), src.into()]);
        return;
    }
    let path = policy
        .validate_path(src)
        .ok()
        .and_then(|path| path.into_os_string().into_string().ok())
        .unwrap_or_default();
    args.extend(
        policy
            .ffmpeg_input_options(Path::new(&path))
            .into_iter()
            .map(String::from),
    );
    args.extend(["-i".into(), path]);
}

pub(super) fn ffmpeg_has_encoder(name: &str) -> bool {
    static ENCODERS: OnceLock<String> = OnceLock::new();
    ENCODERS
        .get_or_init(|| {
            Command::new("ffmpeg")
                .args(["-hide_banner", "-encoders"])
                .output()
                .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
                .unwrap_or_default()
        })
        .split_whitespace()
        .any(|encoder| encoder == name)
}

fn build_volume_expression(base_volume: f64, keyframes: &[(f64, f64)]) -> String {
    if keyframes.is_empty() {
        return format!("{:.6}", base_volume);
    }
    if keyframes.len() == 1 {
        return format!("{:.6}", keyframes[0].1 * base_volume);
    }

    let mut sorted = keyframes.to_vec();
    sorted.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    let last_val = sorted.last().unwrap().1 * base_volume;
    let mut expr = format!("{:.6}", last_val);

    for i in (0..sorted.len() - 1).rev() {
        let (t0, v0_raw) = sorted[i];
        let (t1, v1_raw) = sorted[i + 1];
        let v0 = v0_raw * base_volume;
        let v1 = v1_raw * base_volume;
        let dt = (t1 - t0).max(0.0001);

        let interp = format!("({:.6}+({:.6})*(t-({:.6}))/{:.6})", v0, v1 - v0, t0, dt);
        if i == 0 {
            expr = format!(
                "if(lt(t,{:.6}),{:.6},if(lt(t,{:.6}),{},{}))",
                t0, v0, t1, interp, expr
            );
        } else {
            expr = format!("if(lt(t,{:.6}),{},{})", t1, interp, expr);
        }
    }

    expr
}

pub(super) fn build_audio_filter(config: &PipeConfig, tracks: &[&AudioTrack]) -> String {
    let mut filters = Vec::with_capacity(tracks.len() + 1);
    let range_start = config.start_frame as f64 / config.fps;
    for (index, track) in tracks.iter().enumerate() {
        let skipped_timeline = (range_start - track.timeline_start).max(0.0);
        let source_start = track.start_from + skipped_timeline * track.playback_rate;
        let mut chain = format!(
            "[{}:a:0]atrim=start={:.9},asetpts=PTS-STARTPTS,atempo={:.9}",
            index + 1,
            source_start,
            track.playback_rate,
        );
        if track.volume_keyframes.is_empty() {
            chain.push_str(&format!(",volume={:.9}", track.volume));
        } else {
            // `asetpts=PTS-STARTPTS` resets the trimmed audio stream to t=0.
            // Keyframes use absolute composition seconds, so shift them to the
            // first composition time represented by this trimmed stream.
            let keyframe_origin = range_start.max(track.timeline_start);
            let local_keyframes = track
                .volume_keyframes
                .iter()
                .map(|(time, volume)| (time - keyframe_origin, *volume))
                .collect::<Vec<_>>();
            let expr = build_volume_expression(track.volume, &local_keyframes);
            chain.push_str(&format!(",volume='{}':eval=frame", expr));
        }
        if let Some(duration) = track.duration {
            let remaining = (duration - skipped_timeline).max(0.0);
            chain.push_str(&format!(",atrim=duration={remaining:.9}"));
        }
        let relative_start = (track.timeline_start - range_start).max(0.0);
        if relative_start > 0.0 {
            let delay_ms = (relative_start * 1000.0).round() as u64;
            chain.push_str(&format!(",adelay={delay_ms}:all=1"));
        }
        chain.push_str(&format!("[a{index}]"));
        filters.push(chain);
    }

    let labels = (0..tracks.len())
        .map(|index| format!("[a{index}]"))
        .collect::<String>();
    let output_fps = config.fps / config.frame_step as f64;
    let output_duration = config.duration_in_frames as f64 / output_fps;
    if tracks.len() == 1 {
        filters.push(format!(
            "{labels}apad,atrim=duration={output_duration:.9},asetpts=N/SR/TB[aout]"
        ));
    } else {
        filters.push(format!(
            "{labels}amix=inputs={}:normalize=0:duration=longest,apad,atrim=duration={output_duration:.9},asetpts=N/SR/TB[aout]",
            tracks.len()
        ));
    }
    filters.join(";")
}

pub(super) struct FfmpegFrameSink<'a, W: Write> {
    pub(super) control: &'a RenderControl,
    pub(super) started: Instant,
    pub(super) input_width: u32,
    pub(super) input_height: u32,
    pub(super) output_width: u32,
    pub(super) output_height: u32,
    pub(super) total: u32,
    pub(super) start_frame: u32,
    pub(super) frame_step: u32,
    pub(super) stdin: &'a mut W,
}

impl<W: Write> FrameSink for FfmpegFrameSink<'_, W> {
    fn consume(&mut self, frame: u32, rgba: &[u8]) -> Result<(), RasterError> {
        self.control.check(self.started)?;
        let scaled = scale_rgba_frame(
            rgba,
            self.input_width,
            self.input_height,
            self.output_width,
            self.output_height,
        )?;
        self.stdin
            .write_all(&scaled)
            .map_err(|e| RasterError::ImageEncode(format!("FFmpeg pipe write error: {e}")))?;
        tracing::debug!(
            frame = self.start_frame + frame * self.frame_step,
            bytes = scaled.len(),
            "frame written to FFmpeg pipe"
        );
        if let Some(callback) = &self.control.progress {
            callback(RenderProgress {
                completed_frames: frame + 1,
                total_frames: self.total,
                frame: self.start_frame + frame * self.frame_step,
            });
        }
        self.control.report_encoding_progress(EncodingProgress {
            encoded_frames: frame + 1,
            total_frames: self.total,
        });
        Ok(())
    }
}

pub(super) fn spawn_ffmpeg(config: &PipeConfig) -> std::io::Result<std::process::Child> {
    let ffmpeg_args = build_pipe_ffmpeg_args(config);
    Command::new("ffmpeg")
        .args(&ffmpeg_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
}

pub(super) fn render_with_ffmpeg<F, B, E>(
    mut ffmpeg: std::process::Child,
    backend: &B,
    config: &PipeConfig,
    scene_fn: &F,
    concurrency: usize,
    width: u32,
    height: u32,
    output_width: u32,
    output_height: u32,
    fps: f64,
    total: u32,
    started: Instant,
    output_preexisted: bool,
) -> Result<(), RasterError>
where
    B: RasterizerBackend + Send + Sync,
    F: Fn(u32) -> Result<Scene, E> + Send + Sync,
    E: std::fmt::Display + Send,
{
    let mut stdin = match ffmpeg.stdin.take() {
        Some(stdin) => stdin,
        None => {
            let _ = ffmpeg.kill();
            let _ = ffmpeg.wait();
            return Err(RasterError::Init("Failed to open FFmpeg stdin".into()));
        }
    };

    let render_result = {
        let mut sink = FfmpegFrameSink {
            control: &config.control,
            started,
            input_width: width,
            input_height: height,
            output_width,
            output_height,
            total,
            start_frame: config.start_frame,
            frame_step: config.frame_step,
            stdin: &mut stdin,
        };
        render_frames_into_sink(
            backend,
            config,
            scene_fn,
            concurrency,
            width,
            height,
            fps,
            total,
            started,
            &mut sink,
        )
    };

    if render_result.is_ok() {
        tracing::debug!("flushing FFmpeg stdin after render");
        let _ = stdin.flush();
        tracing::debug!("FFmpeg stdin flush completed");
    }
    tracing::debug!("closing FFmpeg stdin to signal EOF");
    drop(stdin); // EOF for FFmpeg

    if let Err(error) = render_result {
        let _ = ffmpeg.kill();
        let _ = ffmpeg.wait();
        remove_failed_output(&config.output, output_preexisted);
        return Err(error);
    }

    tracing::debug!("waiting for FFmpeg process to exit");
    let output = match wait_for_ffmpeg(ffmpeg, &config.control, started) {
        Ok(output) => output,
        Err(error) => {
            remove_failed_output(&config.output, output_preexisted);
            return Err(error);
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        remove_failed_output(&config.output, output_preexisted);
        return Err(RasterError::ImageEncode(format!(
            "FFmpeg exited with non-zero status {:?}: {}",
            output.status.code(),
            stderr.trim()
        )));
    }
    Ok(())
}

pub(super) fn wait_for_ffmpeg(
    mut child: std::process::Child,
    control: &RenderControl,
    started: Instant,
) -> Result<std::process::Output, RasterError> {
    tracing::debug!("FFmpeg wait loop started");
    loop {
        if let Err(error) = control.check(started) {
            tracing::debug!(error = %error, "FFmpeg wait interrupted by render control");
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                tracing::debug!(?status, "FFmpeg process exited");
                let mut stderr = Vec::new();
                if let Some(mut pipe) = child.stderr.take() {
                    pipe.read_to_end(&mut stderr).map_err(|error| {
                        RasterError::ImageEncode(format!("FFmpeg stderr read error: {error}"))
                    })?;
                }
                return Ok(std::process::Output {
                    status,
                    stdout: Vec::new(),
                    stderr,
                });
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(RasterError::ImageEncode(format!(
                    "FFmpeg wait error: {error}"
                )));
            }
        }
    }
}
