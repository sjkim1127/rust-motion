//! System diagnostics, external dependency verification, and hardware acceleration detection.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCheck {
    pub available: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoders: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TempDirCheck {
    pub path: String,
    pub writable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DoctorReport {
    pub ok: bool,
    /// Whether this build includes the optional `ffmpeg-cli` feature. Without it `ffmpeg` and
    /// `ffprobe` are never run and are always reported as unavailable.
    #[serde(default)]
    pub ffmpeg_cli: bool,
    pub ffmpeg: ToolCheck,
    pub ffprobe: ToolCheck,
    pub node: ToolCheck,
    pub temp_dir: TempDirCheck,
    #[serde(default)]
    pub gpu: crate::gpu_report::GpuCheck,
    pub hw_accel: String,
    #[serde(default)]
    pub native_encoders: Vec<String>,
    pub supported_codecs: Vec<String>,
}

/// Run `cmd args` and report whether it succeeded and its first output line.
///
/// Only external tools that are optional features are checked this way: Node.js for the browser
/// backend and, with the `ffmpeg-cli` feature, `ffmpeg`/`ffprobe`.
pub(crate) fn check_command_output(cmd: &str, args: &[&str]) -> (bool, Option<String>) {
    match std::process::Command::new(cmd).args(args).output() {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let first_line = stdout.lines().next().unwrap_or("").trim().to_string();
            (true, Some(first_line))
        }
        _ => (false, None),
    }
}

#[cfg(feature = "ffmpeg-cli")]
pub(crate) fn check_ffmpeg_encoder_supported(name: &str) -> bool {
    std::process::Command::new("ffmpeg")
        .args(["-v", "quiet", "-encoders"])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).contains(name))
        .unwrap_or(false)
}

/// Whether an `ffmpeg` executable is usable. Always `false` without the `ffmpeg-cli` feature,
/// in which case nothing is executed.
pub(crate) fn ffmpeg_cli_tool(tool: &str) -> (bool, Option<String>) {
    if cfg!(feature = "ffmpeg-cli") {
        check_command_output(tool, &["-version"])
    } else {
        (false, None)
    }
}

/// Verify local environment, optional external tools (Node, and FFmpeg/FFprobe in builds with
/// the `ffmpeg-cli` feature), and hardware encoding capabilities.
pub fn run_doctor() -> DoctorReport {
    let (ffmpeg_avail, ffmpeg_ver) = ffmpeg_cli_tool("ffmpeg");
    let (ffprobe_avail, ffprobe_ver) = ffmpeg_cli_tool("ffprobe");
    let (node_avail, node_ver) = check_command_output("node", &["--version"]);

    #[allow(unused_mut)]
    let mut encoders: Vec<String> = Vec::new();
    #[cfg(feature = "ffmpeg-cli")]
    if ffmpeg_avail {
        for enc in ["libx264", "libx265", "libvpx-vp9", "prores", "libsvtav1"] {
            if check_ffmpeg_encoder_supported(enc) {
                encoders.push(enc.to_string());
            }
        }
    }

    let temp_dir_path = std::env::temp_dir();
    let temp_probe_file = temp_dir_path.join(format!(
        "rust_motion_doctor_probe_{}.tmp",
        std::process::id()
    ));
    let temp_writable = std::fs::write(&temp_probe_file, b"ok").is_ok()
        && std::fs::remove_file(&temp_probe_file).is_ok();

    // Only VideoToolbox is wired into the built-in encoder. Other platforms encode on the CPU;
    // NVENC is reachable only through FFmpeg.
    let hw_accel = if rust_motion_media_hwaccel::is_videotoolbox_available() {
        "videotoolbox (hardware acceleration available)".into()
    } else if ffmpeg_avail && cfg!(not(target_os = "macos")) {
        "none built in (cpu rasterizer and encoder; FFmpeg may offer nvenc/vaapi)".into()
    } else {
        "none (cpu rasterizer and encoder)".into()
    };

    let vt_available = rust_motion_media_hwaccel::is_videotoolbox_available();
    let mut native_encoders = vec![
        "h264 (pure-rust)".into(),
        "mp4 (streaming)".into(),
        "rmlc (lossless)".into(),
        "png".into(),
        "jpeg".into(),
        "webp".into(),
    ];
    if vt_available {
        native_encoders.push("h264 (videotoolbox)".into());
        native_encoders.push("hevc (videotoolbox)".into());
    }
    if rust_motion_media_hwaccel::is_audiotoolbox_available() {
        native_encoders.push("aac (audiotoolbox)".into());
    }
    native_encoders.push("aac (pure-rust)".into());
    if cfg!(all(target_os = "macos", feature = "metal")) {
        native_encoders.push("metal (apple-silicon zero-copy)".into());
    }

    let mut supported_codecs: Vec<String> = vec![
        "h264".into(),
        "lossless".into(),
        "png".into(),
        "jpeg".into(),
        "webp".into(),
    ];
    if vt_available || ffmpeg_avail {
        supported_codecs.push("h265".into());
    }
    if ffmpeg_avail {
        supported_codecs.extend(["vp9".into(), "av1".into(), "prores".into(), "gif".into()]);
    }

    // H.264/MP4 (with AAC audio) and still image rendering are built into Rust Motion; FFmpeg and
    // FFprobe exist only behind the optional `ffmpeg-cli` feature for extended formats.
    let ok = temp_writable;

    DoctorReport {
        ok,
        ffmpeg_cli: cfg!(feature = "ffmpeg-cli"),
        ffmpeg: ToolCheck {
            available: ffmpeg_avail,
            path: if ffmpeg_avail {
                Some("ffmpeg".into())
            } else {
                None
            },
            version: ffmpeg_ver,
            encoders: if ffmpeg_avail { Some(encoders) } else { None },
        },
        ffprobe: ToolCheck {
            available: ffprobe_avail,
            path: if ffprobe_avail {
                Some("ffprobe".into())
            } else {
                None
            },
            version: ffprobe_ver,
            encoders: None,
        },
        node: ToolCheck {
            available: node_avail,
            path: if node_avail {
                Some("node".into())
            } else {
                None
            },
            version: node_ver,
            encoders: None,
        },
        temp_dir: TempDirCheck {
            path: temp_dir_path.display().to_string(),
            writable: temp_writable,
        },
        gpu: crate::gpu_report::check_gpu(),
        hw_accel,
        native_encoders,
        supported_codecs,
    }
}
