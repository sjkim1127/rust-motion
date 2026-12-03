//! The media sandbox must also hold for files FFmpeg reaches *through* a container.
//! Compiled only with the optional `ffmpeg-cli` feature (needs `ffmpeg` and `ffprobe` on PATH).
//!
//! `MediaSecurityPolicy` validates the path a scene names, but playlist and
//! sequence demuxers open further files on their own.

#![cfg(feature = "ffmpeg-cli")]

use image::RgbaImage;
use rust_motion_rasterizer::{
    render_to_ffmpeg_pipe, AudioTrack, FrameConfig, HwAccel, ImageFit, MediaSecurityPolicy,
    PipeConfig, RasterError, RasterizerBackend, Scene, SceneNode, TinySkiaBackend, VideoCodec,
};
use std::path::{Path, PathBuf};
use std::process::Command;

fn ffmpeg_available() -> bool {
    ["ffmpeg", "ffprobe"].iter().all(|tool| {
        Command::new(tool)
            .arg("-version")
            .output()
            .is_ok_and(|output| output.status.success())
    })
}

fn ffmpeg(args: &[&str], output: &Path) {
    let result = Command::new("ffmpeg")
        .args(["-y", "-nostdin", "-loglevel", "error"])
        .args(args)
        .arg(output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "failed to generate {}: {}",
        output.display(),
        String::from_utf8_lossy(&result.stderr)
    );
}

const RED_VIDEO: &[&str] = &["-f", "lavfi", "-i", "color=c=red:s=16x16:r=5:d=1"];
const TONE: &[&str] = &["-f", "lavfi", "-i", "sine=frequency=440:duration=1"];

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    outside: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        Self {
            _dir: dir,
            root,
            outside,
        }
    }

    fn sandbox(&self) -> MediaSecurityPolicy {
        MediaSecurityPolicy::sandboxed([&self.root])
    }

    /// An MP4 with a video and an audio stream, outside the sandbox root.
    fn secret_video(&self) -> PathBuf {
        let path = self.outside.join("secret.mp4");
        let args = [
            RED_VIDEO,
            TONE,
            &["-shortest", "-c:v", "mpeg4", "-c:a", "aac"],
        ]
        .concat();
        ffmpeg(&args, &path);
        path
    }

    /// An HLS playlist inside the root whose segment is `target`.
    fn hls_playlist(&self, name: &str, target: &Path) -> PathBuf {
        let path = self.root.join(name);
        std::fs::write(
            &path,
            format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:1,\n{}\n#EXT-X-ENDLIST\n",
                target.display()
            ),
        )
        .unwrap();
        path
    }

    /// An `ffconcat` script inside the root that includes `target` through an
    /// in-root symlink.
    #[cfg(unix)]
    fn concat_through_symlink(&self, name: &str, target: &Path) -> PathBuf {
        let extension = target.extension().unwrap().to_str().unwrap();
        let link = format!("link.{extension}");
        std::os::unix::fs::symlink(target, self.root.join(&link)).unwrap();
        let path = self.root.join(name);
        std::fs::write(&path, format!("ffconcat version 1.0\nfile '{link}'\n")).unwrap();
        path
    }
}

fn render_video(backend: &TinySkiaBackend, source: &Path) -> Result<RgbaImage, RasterError> {
    let mut scene = Scene::new();
    scene.push(SceneNode::Video {
        src: source.display().to_string(),
        time: 0.0,
        looped: false,
        x: 0.0,
        y: 0.0,
        w: 16.0,
        h: 16.0,
        fit: ImageFit::Cover,
        opacity: 1.0,
        interpolation: Default::default(),
        time_remap: None,
    });
    // A single-frame image only survives the decoder's `fps` filter when the
    // sampling rate is at least the image demuxer's 25 FPS.
    backend.render_frame(&scene, &FrameConfig::new(16, 16, 0, 25.0))
}

fn assert_red(frame: &RgbaImage) {
    let pixel = frame.get_pixel(8, 8);
    assert!(
        pixel[0] > 200 && pixel[1] < 60 && pixel[2] < 60,
        "expected a red frame, got {pixel:?}"
    );
}

fn render_audio(
    policy: MediaSecurityPolicy,
    source: &str,
    output: &Path,
) -> Result<(), RasterError> {
    let config = PipeConfig::new(16, 16, 5.0, 5, output)
        .with_codec(VideoCodec::ProRes)
        .with_hw_accel(HwAccel::Disabled)
        .with_audio_tracks([AudioTrack::new(source)])
        .with_security_policy(policy);
    render_to_ffmpeg_pipe(&TinySkiaBackend::headless(), &config, |_| Scene::new())
}

/// `source` leads outside the root: permissive renders it (so the fixture really
/// does follow the reference), the sandbox must refuse the demuxer.
fn assert_video_reference_is_sandboxed(fixture: &Fixture, source: &Path) {
    let permissive = TinySkiaBackend::headless();
    assert_red(&render_video(&permissive, source).unwrap());

    let sandboxed = TinySkiaBackend::headless_with_policy(fixture.sandbox());
    let error = render_video(&sandboxed, source).unwrap_err().to_string();
    assert!(error.contains("not on whitelist"), "{error}");
}

fn assert_audio_reference_is_sandboxed(fixture: &Fixture, source: &Path) {
    let source = source.display().to_string();
    let allowed = fixture.outside.join("permissive.mov");
    render_audio(MediaSecurityPolicy::permissive(), &source, &allowed).unwrap();

    let denied = fixture.outside.join("sandboxed.mov");
    let error = render_audio(fixture.sandbox(), &source, &denied)
        .unwrap_err()
        .to_string();
    // FFmpeg reports why it refused the input, unless it exits before the first
    // frame is written and only the broken pipe is seen.
    assert!(
        error.contains("not on whitelist") || error.contains("pipe write error"),
        "{error}"
    );
    assert!(!denied.exists());
}

#[test]
fn hls_segment_outside_the_root_is_rejected() {
    if !ffmpeg_available() {
        eprintln!("skipping HLS sandbox test: FFmpeg or FFprobe is unavailable");
        return;
    }
    let fixture = Fixture::new();
    let playlist = fixture.hls_playlist("x.m3u8", &fixture.secret_video());
    assert_video_reference_is_sandboxed(&fixture, &playlist);
    assert_audio_reference_is_sandboxed(&fixture, &playlist);
}

#[cfg(unix)]
#[test]
fn concat_script_disguised_as_mp4_is_rejected() {
    if !ffmpeg_available() {
        eprintln!("skipping concat sandbox test: FFmpeg or FFprobe is unavailable");
        return;
    }
    let fixture = Fixture::new();
    let script = fixture.concat_through_symlink("concat.mp4", &fixture.secret_video());
    assert_video_reference_is_sandboxed(&fixture, &script);
    assert_audio_reference_is_sandboxed(&fixture, &script);
}

#[cfg(unix)]
#[test]
fn concat_audio_script_disguised_as_wav_is_rejected() {
    if !ffmpeg_available() {
        eprintln!("skipping concat audio sandbox test: FFmpeg or FFprobe is unavailable");
        return;
    }
    let fixture = Fixture::new();
    let secret = fixture.outside.join("secret.wav");
    ffmpeg(TONE, &secret);
    let script = fixture.concat_through_symlink("concat.wav", &secret);
    assert_audio_reference_is_sandboxed(&fixture, &script);
}

/// The scene names an in-root PNG whose name is also an image sequence pattern
/// matching a symlink to a file outside the root. A sandboxed FFmpeg must read
/// the named file (red), never the pattern's match (blue).
#[cfg(unix)]
#[test]
fn image_sequence_pattern_reads_only_the_named_file() {
    if !ffmpeg_available() {
        eprintln!("skipping image sequence sandbox test: FFmpeg or FFprobe is unavailable");
        return;
    }
    let fixture = Fixture::new();
    let plain = fixture.root.join("plain.png");
    ffmpeg(&[RED_VIDEO, &["-frames:v", "1"]].concat(), &plain);
    let pattern = fixture.root.join("frame%d.png");
    std::fs::rename(&plain, &pattern).unwrap();
    let secret = fixture.outside.join("secret.png");
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=16x16",
            "-frames:v",
            "1",
        ],
        &secret,
    );
    std::os::unix::fs::symlink(&secret, fixture.root.join("frame0.png")).unwrap();

    let sandboxed = TinySkiaBackend::headless_with_policy(fixture.sandbox());
    match render_video(&sandboxed, &pattern) {
        Ok(frame) => assert_red(&frame),
        Err(error) => {
            let error = error.to_string();
            assert!(error.contains("not on whitelist"), "{error}");
        }
    }
}

#[test]
fn switching_to_a_sandbox_does_not_reuse_permissive_decodes() {
    if !ffmpeg_available() {
        eprintln!("skipping sandbox cache test: FFmpeg or FFprobe is unavailable");
        return;
    }
    let fixture = Fixture::new();
    let playlist = fixture.hls_playlist("x.m3u8", &fixture.secret_video());
    let backend = TinySkiaBackend::headless();
    assert_red(&render_video(&backend, &playlist).unwrap());

    let backend = backend.with_security_policy(fixture.sandbox());
    let error = render_video(&backend, &playlist).unwrap_err().to_string();
    assert!(error.contains("not on whitelist"), "{error}");
}

#[test]
fn sandbox_still_decodes_ordinary_video() {
    if !ffmpeg_available() {
        eprintln!("skipping sandboxed video test: FFmpeg or FFprobe is unavailable");
        return;
    }
    let fixture = Fixture::new();
    let backend = TinySkiaBackend::headless_with_policy(fixture.sandbox());
    let cases: [(&str, &[&str]); 10] = [
        ("video.mp4", &["-c:v", "mpeg4"]),
        ("video.mov", &["-c:v", "mpeg4"]),
        ("video.mkv", &["-c:v", "ffv1"]),
        ("video.avi", &["-c:v", "mpeg4"]),
        ("video.ts", &["-c:v", "mpeg2video", "-r", "25"]),
        ("video.nut", &["-c:v", "ffv1"]),
        ("video.gif", &[]),
        ("video.apng", &["-f", "apng"]),
        ("still.png", &["-frames:v", "1"]),
        ("still.bmp", &["-frames:v", "1"]),
    ];
    for (name, codec) in cases {
        let source = fixture.root.join(name);
        ffmpeg(&[RED_VIDEO, codec].concat(), &source);
        let frame = render_video(&backend, &source)
            .unwrap_or_else(|error| panic!("{name} was rejected: {error}"));
        assert_red(&frame);
    }
}

#[test]
fn sandbox_reads_a_jpeg_as_the_single_named_file() {
    if !ffmpeg_available() {
        eprintln!("skipping sandboxed JPEG test: FFmpeg or FFprobe is unavailable");
        return;
    }
    let fixture = Fixture::new();
    // The name is also an image sequence pattern that matches `still0.JPG`.
    let source = fixture.root.join("still%d.JPG");
    let plain = fixture.root.join("plain.JPG");
    ffmpeg(
        &[RED_VIDEO, &["-frames:v", "1", "-f", "image2"]].concat(),
        &plain,
    );
    std::fs::rename(&plain, &source).unwrap();
    #[cfg(unix)]
    {
        let secret = fixture.outside.join("secret.jpg");
        ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=16x16",
                "-frames:v",
                "1",
            ],
            &secret,
        );
        std::os::unix::fs::symlink(&secret, fixture.root.join("still0.JPG")).unwrap();
    }
    let backend = TinySkiaBackend::headless_with_policy(fixture.sandbox());
    let frame = render_video(&backend, &source).unwrap();
    assert_red(&frame);
}

#[test]
fn sandbox_still_mixes_ordinary_audio() {
    if !ffmpeg_available() {
        eprintln!("skipping sandboxed audio test: FFmpeg or FFprobe is unavailable");
        return;
    }
    let fixture = Fixture::new();
    let cases: [(&str, &[&str]); 8] = [
        ("tone.wav", &[]),
        ("tone.flac", &[]),
        ("tone.m4a", &["-c:a", "aac"]),
        ("tone.aac", &["-c:a", "aac"]),
        ("tone.mp2", &["-c:a", "mp2"]),
        ("tone.ac3", &["-c:a", "ac3"]),
        ("tone.aiff", &[]),
        ("tone.mka", &["-c:a", "pcm_s16le"]),
    ];
    for (name, codec) in cases {
        let source = fixture.root.join(name);
        ffmpeg(&[TONE, codec].concat(), &source);
        let output = fixture.outside.join(format!("{name}.mov"));
        render_audio(fixture.sandbox(), &source.display().to_string(), &output)
            .unwrap_or_else(|error| panic!("{name} was rejected: {error}"));
        assert!(output.exists());
    }

    // `file://` URIs reach FFmpeg as the validated path.
    let uri = format!("file://{}", fixture.root.join("tone.wav").display());
    render_audio(fixture.sandbox(), &uri, &fixture.outside.join("uri.mov")).unwrap();
}
