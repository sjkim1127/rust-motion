//! Temporary diagnostic for the video preview stall seen on Windows CI. Delete once explained.
#![cfg(windows)]

use rust_motion_rasterizer::backend::{FrameConfig, RasterizerBackend};
use rust_motion_rasterizer::scene::{ImageFit, Scene, SceneNode};
use rust_motion_rasterizer::{MediaSecurityPolicy, TinySkiaBackend};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn timed<T: Send + 'static>(
    seconds: u64,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx.recv_timeout(Duration::from_secs(seconds))
        .map_err(|_| format!("no result after {seconds}s"))
}

fn decode_like_the_cache(path: String, seek: bool) -> String {
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-loglevel", "error"]);
    if seek {
        command.args(["-ss", "0.500000000"]);
    }
    let started = Instant::now();
    let mut child = match command
        .arg("-i")
        .arg(&path)
        .args([
            "-map",
            "0:v:0",
            "-vf",
            "fps=30.000000000",
            "-an",
            "-sn",
            "-dn",
        ])
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return format!("spawn failed: {error}"),
    };
    let mut stdout = child.stdout.take().expect("stdout");
    let mut stderr = child.stderr.take().expect("stderr");
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let mut frame = vec![0u8; 64 * 36 * 4];
    let outcome = timed(20, move || {
        let read = stdout.read_exact(&mut frame);
        (read.map_err(|error| error.to_string()), frame[0])
    });
    let elapsed = started.elapsed();
    let _ = child.kill();
    let _ = child.wait();
    let errors = errors.join().unwrap_or_default();
    format!("{outcome:?} after {elapsed:?}; stderr={:?}", errors.trim())
}

fn render(policy: MediaSecurityPolicy, path: String, time: f64) -> String {
    let started = Instant::now();
    let outcome = timed(30, move || {
        let mut scene = Scene::new();
        scene.push(SceneNode::Video {
            src: path,
            time,
            looped: false,
            x: 0.0,
            y: 0.0,
            w: 64.0,
            h: 36.0,
            fit: ImageFit::Contain,
            opacity: 1.0,
            interpolation: Default::default(),
            time_remap: None,
        });
        TinySkiaBackend::headless_with_policy(policy)
            .render_frame(&scene, &FrameConfig::new(64, 36, 0, 30.0))
            .map(|image| image.get_pixel(32, 18).0)
            .map_err(|error| error.to_string())
    });
    format!("{outcome:?} after {:?}", started.elapsed())
}

#[test]
fn explain_the_video_stall() {
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("two.mkv");
    let generated = Command::new("ffmpeg")
        .args(["-nostdin", "-y", "-hide_banner", "-loglevel", "error"])
        .args(["-f", "lavfi", "-i", "color=c=red:s=64x36:r=30:d=1"])
        .args(["-f", "lavfi", "-i", "color=c=blue:s=64x36:r=30:d=1"])
        .args(["-filter_complex", "[0:v][1:v]concat=n=2:v=1:a=0"])
        .args(["-c:v", "ffv1"])
        .arg(&file)
        .stdin(Stdio::null())
        .status();
    let canonical = file.canonicalize().expect("canonical");
    let verbatim = canonical.display().to_string();
    let plain = verbatim.trim_start_matches(r"\\?\").to_string();
    let mut report = vec![
        format!("generated: {generated:?}"),
        format!("verbatim path: {verbatim}"),
        format!("plain path:    {plain}"),
    ];
    for (label, path) in [("verbatim", &verbatim), ("plain", &plain)] {
        for seek in [false, true] {
            report.push(format!(
                "raw ffmpeg  {label:8} seek={seek:5}: {}",
                decode_like_the_cache(path.clone(), seek)
            ));
        }
    }
    let sandbox = || MediaSecurityPolicy::sandboxed([dir.path()]);
    for (label, path) in [("verbatim", &verbatim), ("plain", &plain)] {
        for time in [0.0, 0.5] {
            report.push(format!(
                "permissive  {label:8} t={time}: {}",
                render(MediaSecurityPolicy::permissive(), path.clone(), time)
            ));
            report.push(format!(
                "sandboxed   {label:8} t={time}: {}",
                render(sandbox(), path.clone(), time)
            ));
        }
    }
    panic!(
        "diagnostic report (this test always fails)\n{}",
        report.join("\n")
    );
}
