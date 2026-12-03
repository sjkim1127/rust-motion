//! Clean-room pure-Rust H.264 / AVC decoder, implemented from ITU-T Rec. H.264 (ISO/IEC 14496-10).
//!
//! See the crate README for the exact list of supported and unsupported features.
//!
//! ```no_run
//! let mut dec = rust_motion_h264dec::Decoder::new();
//! let stream = std::fs::read("video.h264").unwrap();
//! for pic in dec.decode(&stream, 0).unwrap() {
//!     println!("{}x{} poc {}", pic.width, pic.height, pic.poc);
//! }
//! for pic in dec.flush() {
//!     let _ = pic;
//! }
//! ```

#![allow(clippy::needless_range_loop, clippy::too_many_arguments)]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unimplemented,
        clippy::todo,
        clippy::unreachable
    )
)]

mod cabac;
mod cavlc;
mod deblock;
mod decoder;
mod error;
mod frame;
mod inter;
mod params;
mod slice;
mod slicedec;

pub use decoder::Decoder;
pub use error::{Error, Result};
pub use params::ColorInfo;

/// A decoded, cropped picture in planar 4:2:0, 8 bits per sample.
#[derive(Clone, Debug)]
pub struct Picture {
    /// Cropped luma width.
    pub width: u32,
    /// Cropped luma height.
    pub height: u32,
    pub chroma_width: u32,
    pub chroma_height: u32,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    /// Strides in samples (the planes are tightly packed).
    pub y_stride: usize,
    pub uv_stride: usize,
    /// Presentation timestamp passed to [`Decoder::decode`] with the access unit of this picture.
    pub pts: i64,
    /// Picture order count.
    pub poc: i32,
    /// IDR picture.
    pub key: bool,
    /// VUI colour description (`matrix == 2` when unspecified).
    pub color: ColorInfo,
    /// Sample aspect ratio (0, 0 when unspecified).
    pub sar: (u16, u16),
}

impl Picture {
    /// The raw planar YUV 4:2:0 bytes as written by `ffmpeg -f rawvideo -pix_fmt yuv420p`.
    pub fn to_yuv420(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(self.y.len() + self.u.len() + self.v.len());
        v.extend_from_slice(&self.y);
        v.extend_from_slice(&self.u);
        v.extend_from_slice(&self.v);
        v
    }
}
