//! RMLC v1 container: 32-byte global header followed by length-prefixed frame records.

use std::io::{Read, Write};

use crate::codec::{FrameDecoder, FrameEncoder, FrameType};
use crate::error::{Error, Result};
use crate::{validate_dimensions, MAX_FRAME_COUNT};

/// Container magic bytes.
pub const MAGIC: [u8; 4] = *b"RMLC";
/// Container version written and accepted by this crate.
pub const VERSION: u16 = 1;
/// Pixel format identifier for tightly packed RGBA8 bytes.
pub const PIXEL_FORMAT_RGBA8: u8 = 0;
/// Size of the global container header in bytes.
pub const HEADER_LEN: usize = 32;
/// Size of a frame record header in bytes.
pub const FRAME_HEADER_LEN: usize = 12;

/// Validated global container header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub frame_count: u32,
}

impl Header {
    /// Validate and construct a header.
    pub fn new(
        width: u32,
        height: u32,
        fps_num: u32,
        fps_den: u32,
        frame_count: u32,
    ) -> Result<Self> {
        let header = Self {
            width,
            height,
            fps_num,
            fps_den,
            frame_count,
        };
        header.validate()?;
        Ok(header)
    }

    pub fn validate(&self) -> Result<()> {
        validate_dimensions(self.width, self.height)?;
        if self.fps_num == 0 || self.fps_den == 0 {
            return Err(Error::InvalidHeader(
                "FPS numerator and denominator must be positive",
            ));
        }
        if self.frame_count == 0 || self.frame_count > MAX_FRAME_COUNT {
            return Err(Error::InvalidHeader(
                "frame count must be between 1 and the v1 maximum",
            ));
        }
        Ok(())
    }

    /// Serialize the fixed-size header.
    pub fn to_bytes(&self) -> [u8; HEADER_LEN] {
        let mut bytes = [0u8; HEADER_LEN];
        bytes[0..4].copy_from_slice(&MAGIC);
        bytes[4..6].copy_from_slice(&VERSION.to_le_bytes());
        // bytes[6..8] flags, must be 0
        bytes[8..12].copy_from_slice(&self.width.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.height.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.fps_num.to_le_bytes());
        bytes[20..24].copy_from_slice(&self.fps_den.to_le_bytes());
        bytes[24] = PIXEL_FORMAT_RGBA8;
        // bytes[25..28] reserved, must be 0
        bytes[28..32].copy_from_slice(&self.frame_count.to_le_bytes());
        bytes
    }

    /// Parse and validate a 32-byte header.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != HEADER_LEN {
            return Err(Error::InvalidHeader("header must be exactly 32 bytes"));
        }
        if bytes[0..4] != MAGIC {
            return Err(Error::InvalidHeader("bad magic bytes"));
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version != VERSION {
            return Err(Error::UnsupportedVersion(version));
        }
        let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
        if flags != 0 {
            return Err(Error::InvalidHeader("reserved flags must be zero"));
        }
        if bytes[24] != PIXEL_FORMAT_RGBA8 {
            return Err(Error::InvalidHeader("unsupported pixel format"));
        }
        if bytes[25..28] != [0, 0, 0] {
            return Err(Error::InvalidHeader("reserved header bytes must be zero"));
        }
        let width = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let height = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        let fps_num = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let fps_den = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        let frame_count = u32::from_le_bytes([bytes[28], bytes[29], bytes[30], bytes[31]]);
        Self::new(width, height, fps_num, fps_den, frame_count)
    }
}

/// Maximum payload length the v1 encoder can produce for one frame.
///
/// Each of the four planes has at most `4 + 12 * width` bits per row (the encoder can always
/// choose Rice `k = 10`, where a mapped residual <= 2040 has quotient <= 1), rounded up to bytes.
pub fn max_payload_len(width: u32, height: u32) -> Option<usize> {
    let bits = 4u64
        .checked_mul(u64::from(height))?
        .checked_mul(4u64.checked_add(12u64.checked_mul(u64::from(width))?)?)?;
    let bytes = bits.checked_add(7)? / 8;
    // Keep the value representable by the 32-bit length field.
    if bytes > u64::from(u32::MAX) {
        return None;
    }
    usize::try_from(bytes).ok()
}

/// Metadata for one frame written or read from a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameInfo {
    pub frame_type: FrameType,
    pub payload_len: u32,
    pub crc32: u32,
}

/// A decoded container frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedFrame {
    pub frame_type: FrameType,
    pub crc32: u32,
    pub rgba: Vec<u8>,
}

/// Streaming RMLC container writer.
pub struct LosslessWriter<W: Write> {
    inner: W,
    header: Header,
    encoder: FrameEncoder,
    frames_written: u32,
}

impl<W: Write> LosslessWriter<W> {
    /// Write the global header and prepare to encode frames.
    pub fn new(mut inner: W, header: Header) -> Result<Self> {
        header.validate()?;
        inner.write_all(&header.to_bytes())?;
        let encoder = FrameEncoder::new(header.width, header.height)?;
        Ok(Self {
            inner,
            header,
            encoder,
            frames_written: 0,
        })
    }

    pub fn header(&self) -> Header {
        self.header
    }

    /// Encode and append one RGBA8 frame.
    pub fn write_frame(&mut self, rgba: &[u8]) -> Result<FrameInfo> {
        if self.frames_written >= self.header.frame_count {
            return Err(Error::Frame(
                "more frames than the frame count declared in the header".into(),
            ));
        }
        let encoded = self.encoder.encode(rgba)?;
        let payload_len = u32::try_from(encoded.payload.len())
            .map_err(|_| Error::Frame("frame payload exceeds the container limit".into()))?;
        let mut record = [0u8; FRAME_HEADER_LEN];
        record[0] = encoded.frame_type as u8;
        record[4..8].copy_from_slice(&payload_len.to_le_bytes());
        record[8..12].copy_from_slice(&encoded.crc32.to_le_bytes());
        self.inner.write_all(&record)?;
        self.inner.write_all(&encoded.payload)?;
        self.frames_written += 1;
        Ok(FrameInfo {
            frame_type: encoded.frame_type,
            payload_len,
            crc32: encoded.crc32,
        })
    }

    /// Verify that every declared frame was written, flush, and return the inner writer.
    pub fn finish(mut self) -> Result<W> {
        if self.frames_written != self.header.frame_count {
            return Err(Error::Frame(format!(
                "expected {} frames, wrote {}",
                self.header.frame_count, self.frames_written
            )));
        }
        self.inner.flush()?;
        Ok(self.inner)
    }
}

/// Streaming RMLC container reader.
pub struct LosslessReader<R: Read> {
    inner: R,
    header: Header,
    decoder: FrameDecoder,
    frames_read: u32,
    finished: bool,
}

impl<R: Read> LosslessReader<R> {
    /// Read and validate the global header.
    pub fn new(mut inner: R) -> Result<Self> {
        let mut bytes = [0u8; HEADER_LEN];
        inner.read_exact(&mut bytes).map_err(|error| {
            if error.kind() == std::io::ErrorKind::UnexpectedEof {
                Error::InvalidHeader("truncated header")
            } else {
                Error::Io(error)
            }
        })?;
        let header = Header::parse(&bytes)?;
        let decoder = FrameDecoder::new(header.width, header.height)?;
        Ok(Self {
            inner,
            header,
            decoder,
            frames_read: 0,
            finished: false,
        })
    }

    pub fn header(&self) -> Header {
        self.header
    }

    /// Read and decode the next frame, or return `Ok(None)` after the last declared frame.
    pub fn read_frame(&mut self) -> Result<Option<DecodedFrame>> {
        if self.frames_read >= self.header.frame_count {
            if !self.finished {
                let mut trailing = [0u8; 1];
                match self.inner.read(&mut trailing)? {
                    0 => self.finished = true,
                    _ => return Err(Error::Malformed("trailing data after the last frame")),
                }
            }
            return Ok(None);
        }
        let mut record = [0u8; FRAME_HEADER_LEN];
        self.inner.read_exact(&mut record).map_err(|error| {
            if error.kind() == std::io::ErrorKind::UnexpectedEof {
                Error::Malformed("truncated frame header")
            } else {
                Error::Io(error)
            }
        })?;
        if record[1..4] != [0, 0, 0] {
            return Err(Error::Malformed("reserved frame header bytes must be zero"));
        }
        let frame_type = FrameType::from_u8(record[0])?;
        let payload_len = u32::from_le_bytes([record[4], record[5], record[6], record[7]]);
        let expected_crc = u32::from_le_bytes([record[8], record[9], record[10], record[11]]);
        let limit = max_payload_len(self.header.width, self.header.height)
            .ok_or(Error::Malformed("frame payload limit overflows"))?;
        if payload_len == 0 || payload_len as usize > limit {
            return Err(Error::Malformed(
                "frame payload length is outside the v1 range",
            ));
        }
        let mut payload = vec![0u8; payload_len as usize];
        self.inner.read_exact(&mut payload).map_err(|error| {
            if error.kind() == std::io::ErrorKind::UnexpectedEof {
                Error::Malformed("truncated frame payload")
            } else {
                Error::Io(error)
            }
        })?;
        let rgba = self
            .decoder
            .decode_checked(frame_type, &payload, expected_crc)?;
        self.frames_read += 1;
        Ok(Some(DecodedFrame {
            frame_type,
            crc32: expected_crc,
            rgba,
        }))
    }
}
