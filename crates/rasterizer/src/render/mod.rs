//! Frame rendering coordinator — sequential, parallel, and streaming pipeline modes.
//!
//! # Render Modes
//!
//! | Mode                     | I/O               | Parallelism | Best for                         |
//! |--------------------------|-------------------|-------------|----------------------------------|
//! | [`render_all_frames`]    | PNG files on disk | Sequential  | Debugging, inspection            |
//! | [`render_parallel`]      | PNG files on disk | Rayon (N cores) | Large renders with disk I/O  |
//! | [`render_to_video`]      | Encoded video file| Rayon + sink| Zero PNG overhead                |
//!
//! ## Pipeline comparison
//!
//! ```text
//! Sequential PNG:   [frame 0] → PNG → [frame 1] → PNG → …
//! Parallel PNG:     [frame 0]
//!                   [frame 1]  (all at once, Rayon)
//!                   [frame 2] → disk
//!
//! Video streaming:  bounded render window → ordered RGBA frames → built-in encoder → MP4
//!                   Zero disk I/O, zero PNG compression overhead
//! ```
//!
//! Split by concern: [`types`] holds the configuration, progress and control types, [`frames`]
//! and [`still`] the PNG/still modes, [`pipe`] and [`stream`] the video streaming mode,
//! [`native_h264`] the built-in encoder sink and [`audio`] the native audio mixer. The optional
//! FFmpeg subprocess backend (the `ffmpeg-cli` feature) lives in `ffmpeg_cli`. Everything public
//! is re-exported here, so existing `render::Item` paths keep working.

use crate::backend::{FrameConfig, FrameSink, RasterError, RasterizerBackend};
use crate::scene::{AudioTrack, Scene};
use crate::security::MediaSecurityPolicy;
use image::RgbaImage;
use rayon::prelude::*;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod audio;
#[cfg(feature = "ffmpeg-cli")]
mod ffmpeg_cli;
mod frames;
mod native_h264;
mod native_rmlc;
mod pipe;
mod still;
mod stream;
#[cfg(test)]
mod tests;
mod types;

use audio::*;
#[cfg(feature = "ffmpeg-cli")]
pub use ffmpeg_cli::*;
pub use frames::*;
use native_h264::NativeH264FrameSink;
use native_rmlc::NativeLosslessFrameSink;
pub use pipe::*;
pub use still::*;
use stream::*;
pub use types::*;
