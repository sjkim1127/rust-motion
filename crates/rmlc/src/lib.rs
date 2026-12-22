//! Clean-room pure-Rust lossless RGBA video codec and container (RMLC v1).
//!
//! The normative bitstream and container description lives in
//! `docs/specifications/rmlc-v1.md`. This crate is the reference implementation:
//! lossless RGBA8 frames (alpha preserved exactly), reversible YCoCg-R colour
//! transform, spatial median prediction, previous-frame delta prediction, and
//! row-selected Rice coding. The only runtime dependency is `thiserror`.
//!
//! ```no_run
//! use rust_motion_rmlc::{Header, LosslessWriter};
//!
//! let header = Header::new(64, 64, 30, 1, 2).unwrap();
//! let mut writer = LosslessWriter::new(std::fs::File::create("out.rmlc").unwrap(), header).unwrap();
//! let rgba = vec![0u8; 64 * 64 * 4];
//! writer.write_frame(&rgba).unwrap();
//! writer.write_frame(&rgba).unwrap();
//! writer.finish().unwrap();
//! ```

mod bitstream;
mod codec;
mod container;
mod crc32;
mod error;

pub use codec::{EncodedFrame, FrameDecoder, FrameEncoder, FrameType};
pub use container::{
    max_payload_len, DecodedFrame, FrameInfo, Header, LosslessReader, LosslessWriter,
    FRAME_HEADER_LEN, HEADER_LEN, MAGIC, PIXEL_FORMAT_RGBA8, VERSION,
};
pub use crc32::crc32;
pub use error::{Error, Result};

/// Largest width or height accepted by this implementation.
pub const MAX_DIMENSION: u32 = 8192;
/// Largest number of pixels per frame accepted by this implementation (8K UHD: 7680 x 4320).
pub const MAX_PIXELS: u64 = 33_554_432;
/// Largest frame count declared in a container header.
pub const MAX_FRAME_COUNT: u32 = 1_000_000;

pub(crate) fn validate_dimensions(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 {
        return Err(Error::InvalidHeader("frame dimensions must be positive"));
    }
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(Error::InvalidHeader(
            "frame dimensions exceed the implementation maximum",
        ));
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_PIXELS {
        return Err(Error::InvalidHeader(
            "frame pixel count exceeds the implementation maximum",
        ));
    }
    Ok(())
}
