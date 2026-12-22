//! Inspect commands and capability reporting for backends, codecs, and compositions.

use serde::{Deserialize, Serialize};

use crate::composition::built_in_registry;
#[cfg(feature = "ffmpeg-cli")]
use crate::doctor::check_ffmpeg_encoder_supported;
use crate::doctor::ffmpeg_cli_tool;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BackendCapability {
    pub name: String,
    pub tier: String,
    pub status: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CodecCapability {
    pub codec: String,
    pub extensions: Vec<String>,
    pub is_video: bool,
    pub available: bool,
}

/// Inspect supported rendering backends and capability matrix.
pub fn run_inspect_backends() -> Vec<BackendCapability> {
    vec![
        BackendCapability {
            name: "native".into(),
            tier: "reference".into(),
            status: "supported".into(),
            description: "High-performance browser-free CPU rasterizer with deterministic frame evaluation (reference backend)".into(),
        },
        {
            let gpu = crate::gpu_report::check_gpu();
            BackendCapability {
                name: "gpu".into(),
                tier: "experimental".into(),
                status: if !gpu.compiled {
                    "not compiled (--features gpu)".into()
                } else if gpu.available {
                    "available".into()
                } else {
                    "unavailable".into()
                },
                description: format!(
                    "Hardware-accelerated WGPU pipeline (Metal, Vulkan, DX12) with GPU texture cache and compositor; unsupported effects fall back to the CPU rasterizer. Adapter: {}",
                    gpu.summary()
                ),
            }
        },
        BackendCapability {
            name: "metal".into(),
            tier: "native-gpu".into(),
            status: if cfg!(all(target_os = "macos", feature = "metal")) {
                "supported".into()
            } else {
                "optional (macos --features metal)".into()
            },
            description: "Native Apple Silicon Metal compute executor with zero-copy IOSurface VideoToolbox encoding".into(),
        },
        BackendCapability {
            name: "browser".into(),
            tier: "optional".into(),
            status: "supported with fallback".into(),
            description: "Headless WebCodecs and DOM rendering via Node/Chromium worker".into(),
        },
    ]
}

/// Inspect supported codecs and system encoder availability.
///
/// H.264, lossless RMLC and the still formats are built in. HEVC needs macOS VideoToolbox. VP9,
/// AV1, ProRes and GIF output exist only in builds with the optional `ffmpeg-cli` feature and
/// FFmpeg on `PATH`.
pub fn run_inspect_codecs() -> Vec<CodecCapability> {
    let (ffmpeg_avail, _) = ffmpeg_cli_tool("ffmpeg");
    #[cfg(not(feature = "ffmpeg-cli"))]
    let ffmpeg_encoder = |_name: &str| false;
    #[cfg(feature = "ffmpeg-cli")]
    let ffmpeg_encoder = check_ffmpeg_encoder_supported;
    vec![
        CodecCapability {
            codec: "h264".into(),
            extensions: vec!["mp4".into()],
            is_video: true,
            available: true,
        },
        CodecCapability {
            codec: "hevc".into(),
            extensions: vec!["mp4".into(), "mov".into()],
            is_video: true,
            available: rust_motion_media_hwaccel::is_videotoolbox_available()
                || (ffmpeg_avail && (ffmpeg_encoder("libx265") || ffmpeg_encoder("hevc"))),
        },
        CodecCapability {
            codec: "vp9".into(),
            extensions: vec!["webm".into()],
            is_video: true,
            available: ffmpeg_avail && ffmpeg_encoder("libvpx-vp9"),
        },
        CodecCapability {
            codec: "av1".into(),
            extensions: vec!["webm".into(), "mp4".into()],
            is_video: true,
            available: ffmpeg_avail && ffmpeg_encoder("libsvtav1"),
        },
        CodecCapability {
            codec: "prores".into(),
            extensions: vec!["mov".into()],
            is_video: true,
            available: ffmpeg_avail && ffmpeg_encoder("prores"),
        },
        CodecCapability {
            codec: "gif".into(),
            extensions: vec!["gif".into()],
            is_video: true,
            available: ffmpeg_avail,
        },
        CodecCapability {
            codec: "lossless".into(),
            extensions: vec!["rmlc".into()],
            is_video: true,
            available: true,
        },
        CodecCapability {
            codec: "png".into(),
            extensions: vec!["png".into()],
            is_video: false,
            available: true,
        },
        CodecCapability {
            codec: "jpeg".into(),
            extensions: vec!["jpg".into(), "jpeg".into()],
            is_video: false,
            available: true,
        },
        CodecCapability {
            codec: "webp".into(),
            extensions: vec!["webp".into()],
            is_video: false,
            available: true,
        },
    ]
}

/// List compositions available to the native registry.
pub fn run_inspect_compositions() -> Vec<String> {
    built_in_registry()
        .ids()
        .into_iter()
        .map(str::to_owned)
        .collect()
}
