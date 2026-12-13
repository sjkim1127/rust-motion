//! # rust-motion-renderer
//!
//! Video encoding and web server management for Rust Motion.
//!
//! Equivalent to `@remotion/renderer`.
//!
//! ## Architecture
//!
//! 1. [`EncodeConfig`] — defines video output settings (resolution, FPS, codec, CRF)
//! 2. [`encode_frames`] — stitches frame PNGs into an H.264 MP4 video file with the built-in encoder
//! 3. [`spawn_server`] — embedded web server for web assets and compositions

pub mod encode;
pub mod mp4;
pub mod render_frames;
pub mod server;

#[cfg(feature = "ffmpeg-cli")]
pub use encode::build_ffmpeg_args;
pub use encode::{cleanup_frames, encode_frames, encode_mp4, EncodeConfig};
pub use render_frames::{RenderConfig, RenderError};
pub use server::{
    spawn_server, spawn_server_with_config, ServeMode, ServerConfig, ServerError, ServerHandle,
};
