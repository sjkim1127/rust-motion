//! Decoding a video through the rasterizer must finish, and must release its FFmpeg process.
//!
//! The MCP video preview depends on this. Each case reports where it stopped, so that a stall
//! on a platform that cannot be reproduced locally still names the step.

use rust_motion_rasterizer::backend::{FrameConfig, RasterizerBackend};
use rust_motion_rasterizer::scene::{ImageFit, Scene, SceneNode};
use rust_motion_rasterizer::{MediaSecurityPolicy, TinySkiaBackend};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(30);

/// Render one video node, then drop the backend; describe how far it got within [`WAIT`].
fn render_and_release(policy: MediaSecurityPolicy, path: String, time: f64) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    let started = Instant::now();
    std::thread::spawn(move || {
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
        let backend = TinySkiaBackend::headless_with_policy(policy);
        let frame = backend
            .render_frame(&scene, &FrameConfig::new(64, 36, 0, 30.0))
            .map(|image| image.get_pixel(32, 18).0)
            .map_err(|error| error.to_string());
        let _ = tx.send(format!("frame {frame:?} after {:?}", started.elapsed()));
        drop(backend);
        let _ = tx.send(format!("released after {:?}", started.elapsed()));
    });
    let mut steps = Vec::new();
    while steps.len() < 2 {
        match rx.recv_timeout(WAIT) {
            Ok(step) => steps.push(step),
            Err(_) => {
                steps.push(format!("nothing more within {WAIT:?}"));
                return Err(steps.join("; "));
            }
        }
    }
    if steps[0].contains("Err(") || !steps[0].contains("Ok([2") {
        return Err(steps.join("; "));
    }
    Ok(())
}

#[test]
fn a_video_frame_is_decoded_and_its_decoder_released() {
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
    let Ok(generated) = generated else {
        eprintln!("skipping video decode test: FFmpeg is unavailable");
        return;
    };
    assert!(generated.success());
    let path = file
        .canonicalize()
        .expect("canonical")
        .display()
        .to_string();

    let mut failures = Vec::new();
    for time in [0.0, 0.5] {
        for (label, policy) in [
            ("permissive", MediaSecurityPolicy::permissive()),
            ("sandboxed", MediaSecurityPolicy::sandboxed([dir.path()])),
        ] {
            if let Err(report) = render_and_release(policy, path.clone(), time) {
                failures.push(format!("{label} t={time}: {report}"));
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
