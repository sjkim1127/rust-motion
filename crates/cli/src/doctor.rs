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
    /// Always `false` since the `ffmpeg-cli` feature has been removed. Retained for JSON
    /// compatibility; `ffmpeg` and `ffprobe` are never executed.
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
/// Used only to check optional Node.js availability for the browser backend.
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

/// Verify local environment, optional Node.js runtime, and hardware encoding capabilities.
pub fn run_doctor() -> DoctorReport {
    let (node_avail, node_ver) = check_command_output("node", &["--version"]);

    let temp_dir_path = std::env::temp_dir();
    let temp_probe_file = temp_dir_path.join(format!(
        "rust_motion_doctor_probe_{}.tmp",
        std::process::id()
    ));
    let temp_writable = std::fs::write(&temp_probe_file, b"ok").is_ok()
        && std::fs::remove_file(&temp_probe_file).is_ok();

    let hw_accel = if rust_motion_media_hwaccel::is_videotoolbox_available() {
        "videotoolbox (hardware acceleration available)".into()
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
    if vt_available {
        supported_codecs.push("h265".into());
    }

    // H.264/MP4 (with AAC audio), RMLC lossless and still image rendering are built into Rust Motion.
    let ok = temp_writable;

    DoctorReport {
        ok,
        ffmpeg_cli: false,
        ffmpeg: ToolCheck {
            available: false,
            path: None,
            version: None,
            encoders: None,
        },
        ffprobe: ToolCheck {
            available: false,
            path: None,
            version: None,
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
