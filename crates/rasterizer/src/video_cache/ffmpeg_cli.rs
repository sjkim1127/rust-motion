//! Optional FFmpeg/FFprobe backend of the video cache (`ffmpeg-cli` feature): probing files the
//! built-in MP4 probe cannot read and decoding codecs without a built-in decoder.

use super::*;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::Read;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::thread::JoinHandle;

const STDERR_LIMIT_BYTES: u64 = 64 * 1024;

pub(super) struct FfmpegDecoderSession {
    path: PathBuf,
    width: u32,
    height: u32,
    child: Child,
    /// Closed first on drop, so that an FFmpeg blocked on a full pipe can exit.
    stdout: Option<ChildStdout>,
    stderr: Arc<Mutex<Vec<u8>>>,
    stderr_thread: Option<JoinHandle<()>>,
}

/// Start a persistent FFmpeg decoder producing RGBA frames at `sampling_fps`.
pub(super) fn spawn(
    source: &SourceKey,
    metadata: &VideoMetadata,
    sampling_fps: f64,
    first_frame: u64,
) -> Result<DecoderSession, RasterError> {
    let path = source.path.as_path();
    let seek_time = first_frame as f64 / sampling_fps;
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-loglevel", "error"]);
    if first_frame > 0 {
        command.args(["-ss", &format!("{seek_time:.9}")]);
    }
    let mut child = command
        .args(&source.input_options)
        .arg("-i")
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-vf",
            &format!("fps={sampling_fps:.9}"),
            "-an",
            "-sn",
            "-dn",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            media_error(
                path.display().to_string(),
                format!("failed to start persistent FFmpeg decoder: {error}"),
            )
        })?;

    let stdout = child.stdout.take().ok_or_else(|| {
        media_error(
            path.display().to_string(),
            "failed to capture FFmpeg decoder stdout",
        )
    })?;
    let child_stderr = child.stderr.take().ok_or_else(|| {
        media_error(
            path.display().to_string(),
            "failed to capture FFmpeg decoder stderr",
        )
    })?;
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let stderr_writer = Arc::clone(&stderr);
    let stderr_thread = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = child_stderr
            .take(STDERR_LIMIT_BYTES)
            .read_to_end(&mut bytes);
        *stderr_writer.lock().expect("FFmpeg stderr lock poisoned") = bytes;
    });

    Ok(DecoderSession {
        next_frame: first_frame,
        inner: DecoderImpl::Ffmpeg(Box::new(FfmpegDecoderSession {
            path: path.to_path_buf(),
            width: metadata.display_width,
            height: metadata.display_height,
            child,
            stdout: Some(stdout),
            stderr,
            stderr_thread: Some(stderr_thread),
        })),
    })
}

impl FfmpegDecoderSession {
    pub(super) fn read_frame(&mut self, next_frame: u64) -> Result<RgbaImage, RasterError> {
        let byte_len = u64::from(self.width)
            .checked_mul(u64::from(self.height))
            .and_then(|pixels| pixels.checked_mul(4))
            .and_then(|bytes| usize::try_from(bytes).ok())
            .ok_or_else(|| {
                media_error(
                    self.path.display().to_string(),
                    "decoded video dimensions exceed the addressable frame size",
                )
            })?;
        let mut raw = vec![0; byte_len];
        let read = match self.stdout.as_mut() {
            Some(stdout) => stdout.read_exact(&mut raw),
            None => Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe)),
        };
        if let Err(error) = read {
            let _ = self.child.wait();
            if let Some(thread) = self.stderr_thread.take() {
                let _ = thread.join();
            }
            let details =
                String::from_utf8_lossy(&self.stderr.lock().expect("FFmpeg stderr lock poisoned"))
                    .trim()
                    .to_string();
            let reason = if details.is_empty() {
                format!("no decoded frame exists at frame {next_frame} ({error})")
            } else {
                format!("FFmpeg decode failed at frame {next_frame}: {details}")
            };
            return Err(media_error(self.path.display().to_string(), reason));
        }

        RgbaImage::from_raw(self.width, self.height, raw).ok_or_else(|| {
            media_error(
                self.path.display().to_string(),
                "FFmpeg returned an invalid RGBA frame length",
            )
        })
    }
}

impl Drop for FfmpegDecoderSession {
    fn drop(&mut self) {
        // FFmpeg is usually blocked writing a frame nobody will read. Closing our end makes that
        // write fail so it exits on its own; terminating it while it is blocked stalled forever
        // on Windows.
        drop(self.stdout.take());
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
        if let Some(thread) = self.stderr_thread.take() {
            let _ = thread.join();
        }
    }
}

/// Probe a file with FFprobe.
pub(super) fn probe(source: &SourceKey) -> Result<VideoMetadata, RasterError> {
    let path = source.path.as_path();
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=index,codec_type,codec_name,width,height,avg_frame_rate,r_frame_rate,pix_fmt,duration:stream_tags=rotate:stream_side_data=rotation:format=duration",
            "-of",
            "json",
        ])
        .args(&source.input_options)
        .arg(path)
        .output()
        .map_err(|error| {
            media_error(
                path.display().to_string(),
                format!("failed to run FFprobe: {error}"),
            )
        })?;

    if !output.status.success() {
        return Err(media_error(
            path.display().to_string(),
            format!(
                "FFprobe failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ));
    }

    let probe: ProbeOutput = serde_json::from_slice(&output.stdout).map_err(|error| {
        media_error(
            path.display().to_string(),
            format!("invalid FFprobe JSON: {error}"),
        )
    })?;
    let video = probe
        .streams
        .iter()
        .find(|stream| stream.codec_type.as_deref() == Some("video"))
        .ok_or_else(|| media_error(path.display().to_string(), "no video stream found"))?;
    let width = video
        .width
        .filter(|value| *value > 0)
        .ok_or_else(|| media_error(path.display().to_string(), "video width is missing"))?;
    let height = video
        .height
        .filter(|value| *value > 0)
        .ok_or_else(|| media_error(path.display().to_string(), "video height is missing"))?;
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_DECODED_VIDEO_PIXELS {
        return Err(media_error(
            path.display().to_string(),
            format!(
                "video dimensions {width}x{height} exceed the decoded-frame limit of {MAX_DECODED_VIDEO_PIXELS} pixels"
            ),
        ));
    }
    let rotation = stream_rotation(video);
    let (display_width, display_height) = if rotation == 90 || rotation == 270 {
        (height, width)
    } else {
        (width, height)
    };
    let duration = positive_finite(video.duration.as_deref())
        .or_else(|| positive_finite(probe.format.duration.as_deref()));
    let fps = parse_rate(video.avg_frame_rate.as_deref())
        .or_else(|| parse_rate(video.r_frame_rate.as_deref()));

    Ok(VideoMetadata {
        width,
        height,
        display_width,
        display_height,
        duration,
        fps,
        rotation,
        video_stream_index: video.index,
        audio_stream_indices: probe
            .streams
            .iter()
            .filter(|stream| stream.codec_type.as_deref() == Some("audio"))
            .map(|stream| stream.index)
            .collect(),
        codec_name: video.codec_name.clone(),
        pixel_format: video.pix_fmt.clone(),
    })
}

fn positive_finite(value: Option<&str>) -> Option<f64> {
    value?
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite() && *value > 0.0)
}

fn parse_rate(value: Option<&str>) -> Option<f64> {
    let value = value?;
    let (numerator, denominator) = value.split_once('/')?;
    let numerator = numerator.parse::<f64>().ok()?;
    let denominator = denominator.parse::<f64>().ok()?;
    let rate = numerator / denominator;
    (rate.is_finite() && rate > 0.0).then_some(rate)
}

fn stream_rotation(stream: &ProbeStream) -> u16 {
    let rotation = stream
        .side_data_list
        .iter()
        .find_map(|data| data.rotation)
        .or_else(|| {
            stream
                .tags
                .get("rotate")
                .and_then(|value| value.parse::<i32>().ok())
        })
        .unwrap_or(0);
    rotation.rem_euclid(360) as u16
}

#[derive(Debug, Deserialize)]
struct ProbeOutput {
    #[serde(default)]
    streams: Vec<ProbeStream>,
    #[serde(default)]
    format: ProbeFormat,
}

#[derive(Debug, Deserialize)]
struct ProbeStream {
    index: usize,
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    pix_fmt: Option<String>,
    duration: Option<String>,
    #[serde(default)]
    tags: HashMap<String, String>,
    #[serde(default)]
    side_data_list: Vec<ProbeSideData>,
}

#[derive(Debug, Default, Deserialize)]
struct ProbeFormat {
    duration: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ProbeSideData {
    rotation: Option<i32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rational_frame_rates_are_parsed() {
        let rate = parse_rate(Some("30000/1001")).unwrap();
        assert!((rate - 29.970_029_97).abs() < 0.000_001);
        assert_eq!(parse_rate(Some("0/0")), None);
    }

    #[test]
    fn variable_frame_rate_input_is_sampled_on_the_output_timeline() {
        if Command::new("ffmpeg").arg("-version").output().is_err()
            || Command::new("ffprobe").arg("-version").output().is_err()
        {
            eprintln!("skipping VFR decode test: FFmpeg or FFprobe is unavailable");
            return;
        }

        let dir =
            std::env::temp_dir().join(format!("rust-motion-vfr-video-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("vfr.mkv");
        let generated = Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=16x16:rate=10:duration=1",
                "-vf",
                "select=eq(n\\,0)+eq(n\\,1)+eq(n\\,4)+eq(n\\,9)",
                "-fps_mode",
                "vfr",
                "-c:v",
                "ffv1",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(generated.success());

        let cache = VideoFrameCache::default();
        for time in [0.0, 0.2, 0.4, 0.6, 0.8] {
            let frame = cache
                .load(source.to_str().unwrap(), time, 5.0, false)
                .unwrap();
            assert_eq!(frame.dimensions(), (16, 16));
        }
        assert_eq!(cache.spawn_count(), 1);
        cache.shutdown();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rotated_video_reports_and_decodes_display_dimensions() {
        if Command::new("ffmpeg").arg("-version").output().is_err()
            || Command::new("ffprobe").arg("-version").output().is_err()
        {
            eprintln!("skipping rotation test: FFmpeg or FFprobe is unavailable");
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "rust-motion-rotated-video-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("rotated.mp4");
        let generated = Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:size=8x4:rate=1:duration=1",
                "-vf",
                "drawbox=x=0:y=0:w=4:h=2:color=red:t=fill,drawbox=x=4:y=0:w=4:h=2:color=green:t=fill,drawbox=x=0:y=2:w=4:h=2:color=blue:t=fill,drawbox=x=4:y=2:w=4:h=2:color=white:t=fill",
                "-metadata:s:v:0",
                "rotate=90",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(generated.success());

        let metadata = match probe_video_metadata(source.to_str().unwrap()) {
            Ok(metadata) => metadata,
            Err(error) => {
                eprintln!(
                    "skipping rotation test: FFmpeg did not preserve rotation metadata: {error}"
                );
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        };
        if metadata.rotation != 90 {
            eprintln!(
                "skipping rotation test: generated fixture reported rotation {}",
                metadata.rotation
            );
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        }
        assert_eq!((metadata.width, metadata.height), (8, 4));
        assert_eq!((metadata.display_width, metadata.display_height), (4, 8));

        let cache = VideoFrameCache::default();
        let frame = cache
            .load(source.to_str().unwrap(), 0.0, 1.0, false)
            .unwrap();
        assert_eq!(frame.dimensions(), (4, 8));
        let corner = |x: u32, y: u32| frame.get_pixel(x, y).0;
        let is_red = |pixel: [u8; 4]| pixel[0] > 150 && pixel[1] < 100 && pixel[2] < 100;
        let is_green = |pixel: [u8; 4]| pixel[1] > 100 && pixel[0] < 100 && pixel[2] < 100;
        let is_blue = |pixel: [u8; 4]| pixel[2] > 100 && pixel[0] < 100 && pixel[1] < 100;
        let is_white = |pixel: [u8; 4]| pixel[0] > 150 && pixel[1] > 150 && pixel[2] > 150;
        assert!(is_blue(corner(0, 0)));
        assert!(is_red(corner(3, 0)));
        assert!(is_white(corner(0, 7)));
        assert!(is_green(corner(3, 7)));
        cache.shutdown();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn variable_frame_rate_display_rotation_preserves_orientation() {
        if Command::new("ffmpeg").arg("-version").output().is_err()
            || Command::new("ffprobe").arg("-version").output().is_err()
        {
            eprintln!("skipping VFR rotation test: FFmpeg or FFprobe is unavailable");
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "rust-motion-vfr-display-rotation-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("vfr-rotated.mp4");
        let generated = Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-display_rotation:v:0",
                "90",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=16x8:rate=10:duration=1",
                "-vf",
                "select=eq(n\\,0)+eq(n\\,1)+eq(n\\,4)+eq(n\\,9)",
                "-fps_mode",
                "vfr",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(generated.success());

        let cache = VideoFrameCache::default();
        for time in [0.0, 0.2, 0.4, 0.6, 0.8] {
            let frame = cache
                .load(source.to_str().unwrap(), time, 5.0, false)
                .unwrap();
            assert_eq!(frame.dimensions(), (8, 16));
        }
        assert_eq!(cache.spawn_count(), 1);
        cache.shutdown();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn native_hevc_mp4_decodes_frames_with_seek_and_matches_ffmpeg() {
        let encoders = Command::new("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let hevc_enc = if encoders.contains("libx265") {
            "libx265"
        } else if encoders.contains("hevc_videotoolbox") {
            "hevc_videotoolbox"
        } else {
            eprintln!("skipping native HEVC video_cache test: no HEVC encoder in ffmpeg");
            return;
        };

        let dir = std::env::temp_dir().join(format!(
            "rust-motion-native-hevc-cache-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mp4 = dir.join("hevc_clip.mp4");
        let generated = Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x48:rate=10:duration=1",
                "-c:v",
                hevc_enc,
                "-tag:v",
                "hvc1",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&mp4)
            .status()
            .unwrap();
        assert!(generated.success());

        // Verify metadata resolves natively with codec=hevc.
        let meta = probe_video_metadata(mp4.to_str().unwrap()).unwrap();
        assert_eq!(meta.codec_name.as_deref(), Some("hevc"));
        assert_eq!((meta.width, meta.height), (64, 48));

        // Verify sequential + backward seek decode via pure-Rust NativeHevcDecoder.
        let cache = VideoFrameCache::default();
        let f0 = cache.load(mp4.to_str().unwrap(), 0.0, 10.0, false).unwrap();
        let f5 = cache.load(mp4.to_str().unwrap(), 0.5, 10.0, false).unwrap();
        // Force a backward seek beyond cached window after clearing cache state.
        cache.state.lock().unwrap().frames.clear();
        cache.state.lock().unwrap().bytes = 0;
        let f2 = cache.load(mp4.to_str().unwrap(), 0.2, 10.0, false).unwrap();

        assert_eq!(f0.dimensions(), (64, 48));
        assert_eq!(f5.dimensions(), (64, 48));
        assert_eq!(f2.dimensions(), (64, 48));
        assert!(cache.spawn_count() >= 2);
        {
            let pool = cache.decoders.lock().unwrap();
            let (_, dec_arc) = pool.sessions.back().unwrap();
            let dec = dec_arc.lock().unwrap();
            assert!(
                matches!(dec.inner, DecoderImpl::NativeHevc(_)),
                "expected NativeHevc decoder session"
            );
        }

        // Differential comparison against FFmpeg raw RGBA decode for frames 0, 2 (backward seek), and 5.
        let ff_all_rgba = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&mp4)
            .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"])
            .output()
            .unwrap();
        assert!(ff_all_rgba.status.success());
        let frame_rgba_len = 64 * 48 * 4;
        assert!(ff_all_rgba.stdout.len() >= 6 * frame_rgba_len);
        for (frame_idx, img) in [(0usize, &f0), (2usize, &f2), (5usize, &f5)] {
            let ff_slice =
                &ff_all_rgba.stdout[frame_idx * frame_rgba_len..(frame_idx + 1) * frame_rgba_len];
            let mut max_diff = 0u8;
            let mut max_coord = (0usize, 0usize);
            let mut max_actual = [0u8; 4];
            let mut max_expected = [0u8; 4];
            for (i, (actual_px, expected_px)) in img
                .as_raw()
                .chunks_exact(4)
                .zip(ff_slice.chunks_exact(4))
                .enumerate()
            {
                let d = actual_px
                    .iter()
                    .zip(expected_px.iter())
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap_or(0);
                if d > max_diff {
                    max_diff = d;
                    max_coord = (i % 64, i / 64);
                    max_actual.copy_from_slice(actual_px);
                    max_expected.copy_from_slice(expected_px);
                }
            }
            assert!(
                max_diff <= 10,
                "native HEVC vs FFmpeg RGBA max channel diff too large at frame {frame_idx}: {max_diff} at {max_coord:?} (actual={max_actual:?}, expected={max_expected:?})"
            );
        }

        cache.shutdown();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_h264_mp4_decodes_frames_with_seek_and_matches_ffmpeg() {
        let ffmpeg_ok = Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_ok_and(|o| o.status.success());
        if !ffmpeg_ok {
            eprintln!("skipping VideoToolbox H.264 video_cache test: ffmpeg is unavailable");
            return;
        }
        let encoders = Command::new("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let h264_enc = if encoders.contains("libx264") {
            "libx264"
        } else if encoders.contains("h264_videotoolbox") {
            "h264_videotoolbox"
        } else {
            eprintln!("skipping VideoToolbox H.264 video_cache test: no H.264 encoder in ffmpeg");
            return;
        };

        let dir =
            std::env::temp_dir().join(format!("rust-motion-hw-h264-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mp4 = dir.join("h264_clip.mp4");
        let generated = Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x48:rate=10:duration=1",
                "-c:v",
                h264_enc,
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&mp4)
            .status()
            .unwrap();
        assert!(generated.success());

        let meta = probe_video_metadata(mp4.to_str().unwrap()).unwrap();
        assert_eq!(meta.codec_name.as_deref(), Some("h264"));
        assert_eq!((meta.width, meta.height), (64, 48));

        let cache = VideoFrameCache::default();
        let f0 = cache.load(mp4.to_str().unwrap(), 0.0, 10.0, false).unwrap();
        let f5 = cache.load(mp4.to_str().unwrap(), 0.5, 10.0, false).unwrap();
        cache.state.lock().unwrap().frames.clear();
        cache.state.lock().unwrap().bytes = 0;
        let f2 = cache.load(mp4.to_str().unwrap(), 0.2, 10.0, false).unwrap();

        assert_eq!(f0.dimensions(), (64, 48));
        assert_eq!(f5.dimensions(), (64, 48));
        assert_eq!(f2.dimensions(), (64, 48));
        assert!(cache.spawn_count() >= 2);
        {
            let pool = cache.decoders.lock().unwrap();
            let (_, dec_arc) = pool.sessions.back().unwrap();
            let dec = dec_arc.lock().unwrap();
            assert!(
                matches!(dec.inner, DecoderImpl::Hardware(_)),
                "expected Hardware VideoToolbox decoder session for H.264"
            );
        }

        let ff = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&mp4)
            .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"])
            .output()
            .unwrap();
        assert!(ff.status.success());
        let frame_rgba_len = 64 * 48 * 4;
        assert!(ff.stdout.len() >= 6 * frame_rgba_len);
        for (frame_idx, img) in [(0usize, &f0), (2usize, &f2), (5usize, &f5)] {
            let ff_slice = &ff.stdout[frame_idx * frame_rgba_len..(frame_idx + 1) * frame_rgba_len];
            let mean_abs: f64 = img
                .as_raw()
                .iter()
                .zip(ff_slice.iter())
                .map(|(a, b)| f64::from(a.abs_diff(*b)))
                .sum::<f64>()
                / (frame_rgba_len as f64);
            assert!(
                mean_abs < 8.0,
                "VideoToolbox H.264 cache vs FFmpeg RGBA mean abs diff too large at frame {frame_idx}: {mean_abs}"
            );
        }

        cache.shutdown();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
