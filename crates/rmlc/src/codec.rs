//! RMLC v1 lossless frame codec: reversible YCoCg-R colour transform, per-row median
//! prediction or previous-frame delta prediction, and row-selected Rice coding.
//!
//! The bitstream layout is specified normatively in `docs/specifications/rmlc-v1.md`.

use crate::bitstream::{BitReader, BitWriter, K_BITS, MAX_RICE_K};
use crate::crc32::crc32;
use crate::error::{Error, Result};
use crate::validate_dimensions;

/// Largest absolute residual mapped by zigzag coding for valid plane samples.
const MAX_ZIGZAG: u32 = 2040;

/// Frame coding mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameType {
    /// Spatial median prediction within the frame.
    Intra = 0,
    /// Each sample is predicted by the same pixel in the previous decoded frame.
    Delta = 1,
}

impl FrameType {
    pub(crate) fn from_u8(value: u8) -> Result<Self> {
        match value {
            0 => Ok(Self::Intra),
            1 => Ok(Self::Delta),
            _ => Err(Error::Malformed("unknown frame type")),
        }
    }
}

/// One encoded frame packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    pub frame_type: FrameType,
    pub payload: Vec<u8>,
    /// CRC-32 of the uncompressed RGBA frame bytes.
    pub crc32: u32,
}

#[derive(Clone)]
struct Planes {
    channels: [Vec<i32>; 4],
}

impl Planes {
    fn new(pixels: usize) -> Self {
        Self {
            channels: std::array::from_fn(|_| vec![0i32; pixels]),
        }
    }
}

fn zigzag(value: i32) -> u32 {
    ((value << 1) ^ (value >> 31)) as u32
}

fn unzigzag(value: u32) -> i32 {
    ((value >> 1) as i32) ^ -((value & 1) as i32)
}

fn median_predictor(left: i32, up: i32, upper_left: i32) -> i32 {
    if upper_left >= left.max(up) {
        left.min(up)
    } else if upper_left <= left.min(up) {
        left.max(up)
    } else {
        left + up - upper_left
    }
}

fn rgba_to_planes(rgba: &[u8], pixels: usize) -> Planes {
    let mut planes = Planes::new(pixels);
    for index in 0..pixels {
        let offset = index * 4;
        let r = i32::from(rgba[offset]);
        let g = i32::from(rgba[offset + 1]);
        let b = i32::from(rgba[offset + 2]);
        let a = i32::from(rgba[offset + 3]);
        let co = r - b;
        let t = b + (co >> 1);
        let cg = g - t;
        let y = t + (cg >> 1);
        planes.channels[0][index] = y;
        planes.channels[1][index] = co;
        planes.channels[2][index] = cg;
        planes.channels[3][index] = a;
    }
    planes
}

fn planes_to_rgba(planes: &Planes, pixels: usize) -> Result<Vec<u8>> {
    let mut rgba = vec![0u8; pixels * 4];
    for index in 0..pixels {
        let y = planes.channels[0][index];
        let co = planes.channels[1][index];
        let cg = planes.channels[2][index];
        let alpha = planes.channels[3][index];
        let t = y - (cg >> 1);
        let g = cg + t;
        let b = t - (co >> 1);
        let r = co + b;
        let valid = (0..=255).contains(&r)
            && (0..=255).contains(&g)
            && (0..=255).contains(&b)
            && (0..=255).contains(&alpha);
        if !valid {
            return Err(Error::Malformed(
                "inverse colour transform produced an out-of-range RGBA sample",
            ));
        }
        let offset = index * 4;
        rgba[offset] = r as u8;
        rgba[offset + 1] = g as u8;
        rgba[offset + 2] = b as u8;
        rgba[offset + 3] = alpha as u8;
    }
    Ok(rgba)
}

fn plane_range(plane: usize) -> (i32, i32) {
    match plane {
        1 | 2 => (-255, 255),
        _ => (0, 255),
    }
}

fn intra_prediction(plane: &[i32], width: usize, x: usize, y: usize) -> i32 {
    let left = if x > 0 { plane[y * width + x - 1] } else { 0 };
    let up = if y > 0 { plane[(y - 1) * width + x] } else { 0 };
    let upper_left = if x > 0 && y > 0 {
        plane[(y - 1) * width + x - 1]
    } else {
        0
    };
    median_predictor(left, up, upper_left)
}

fn write_residual_row(writer: &mut BitWriter, residuals: &[u32]) {
    let mut best_k = 0u8;
    let mut best_cost = u64::MAX;
    for k in 0..=MAX_RICE_K {
        let mut cost = 0u64;
        for &value in residuals {
            cost = cost.saturating_add(u64::from(value >> k) + 1 + u64::from(k));
        }
        if cost < best_cost {
            best_cost = cost;
            best_k = k;
        }
    }
    writer.write_bits(u32::from(best_k), K_BITS);
    for &value in residuals {
        writer.write_rice(value, best_k);
    }
}

fn encode_payload(
    width: u32,
    height: u32,
    frame_type: FrameType,
    planes: &Planes,
    previous: Option<&Planes>,
    residuals: &mut Vec<u32>,
) -> Result<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    let mut writer = BitWriter::new();
    for plane_index in 0..4 {
        let plane = &planes.channels[plane_index];
        for y in 0..h {
            residuals.clear();
            for x in 0..w {
                let index = y * w + x;
                let sample = plane[index];
                let prediction = match frame_type {
                    FrameType::Intra => intra_prediction(plane, w, x, y),
                    FrameType::Delta => {
                        let prev = previous.ok_or_else(|| {
                            Error::Frame("delta frame requires a previous frame".into())
                        })?;
                        prev.channels[plane_index][index]
                    }
                };
                let residual = sample - prediction;
                let mapped = zigzag(residual);
                if mapped > MAX_ZIGZAG {
                    return Err(Error::Frame(format!(
                        "residual {residual} exceeds the RMLC v1 range"
                    )));
                }
                residuals.push(mapped);
            }
            write_residual_row(&mut writer, residuals);
        }
    }
    Ok(writer.finish())
}

fn decode_payload(
    width: u32,
    height: u32,
    frame_type: FrameType,
    payload: &[u8],
    previous: Option<&Planes>,
) -> Result<Planes> {
    let w = width as usize;
    let h = height as usize;
    let pixels = w * h;
    if let FrameType::Delta = frame_type {
        if previous.is_none() {
            return Err(Error::Malformed("delta frame without a previous frame"));
        }
    }
    let mut reader = BitReader::new(payload);
    let mut planes = Planes::new(pixels);
    for plane_index in 0..4 {
        let (min, max) = plane_range(plane_index);
        let plane = &mut planes.channels[plane_index];
        for y in 0..h {
            let k = reader.read_bits(K_BITS)? as u8;
            if k > MAX_RICE_K {
                return Err(Error::Malformed("Rice parameter exceeds the v1 maximum"));
            }
            for x in 0..w {
                let index = y * w + x;
                let prediction = match frame_type {
                    FrameType::Intra => intra_prediction(plane, w, x, y),
                    FrameType::Delta => match previous {
                        Some(prev) => prev.channels[plane_index][index],
                        None => {
                            return Err(Error::Malformed("delta frame without a previous frame"))
                        }
                    },
                };
                let mapped = reader.read_rice(k)?;
                if mapped > MAX_ZIGZAG {
                    return Err(Error::Malformed("residual exceeds the v1 range"));
                }
                let sample = prediction + unzigzag(mapped);
                if sample < min || sample > max {
                    return Err(Error::Malformed(
                        "reconstructed sample is outside its plane range",
                    ));
                }
                plane[index] = sample;
            }
        }
    }
    reader.finish()?;
    Ok(planes)
}

/// Frame encoder with previous-frame state for delta coding.
pub struct FrameEncoder {
    width: u32,
    height: u32,
    previous: Option<Planes>,
    residuals: Vec<u32>,
}

impl FrameEncoder {
    /// Create an encoder for frames of `width` x `height` RGBA8 pixels.
    pub fn new(width: u32, height: u32) -> Result<Self> {
        validate_dimensions(width, height)?;
        Ok(Self {
            width,
            height,
            previous: None,
            residuals: Vec::new(),
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Drop the previous frame so the next frame is coded as intra.
    pub fn reset(&mut self) {
        self.previous = None;
    }

    /// Encode one RGBA8 frame, choosing intra or delta coding by smaller payload.
    ///
    /// The first frame is always intra. The input bytes are preserved exactly.
    pub fn encode(&mut self, rgba: &[u8]) -> Result<EncodedFrame> {
        let pixels = self.width as usize * self.height as usize;
        if rgba.len() != pixels * 4 {
            return Err(Error::Frame(format!(
                "expected {} RGBA bytes for {}x{}, got {}",
                pixels * 4,
                self.width,
                self.height,
                rgba.len()
            )));
        }
        let current = rgba_to_planes(rgba, pixels);
        let Self {
            width,
            height,
            previous,
            residuals,
        } = self;
        let intra_payload =
            encode_payload(*width, *height, FrameType::Intra, &current, None, residuals)?;
        let (frame_type, payload) = if let Some(prev) = previous.as_ref() {
            let delta_payload = encode_payload(
                *width,
                *height,
                FrameType::Delta,
                &current,
                Some(prev),
                residuals,
            )?;
            if delta_payload.len() < intra_payload.len() {
                (FrameType::Delta, delta_payload)
            } else {
                (FrameType::Intra, intra_payload)
            }
        } else {
            (FrameType::Intra, intra_payload)
        };
        let checksum = crc32(rgba);
        *previous = Some(current);
        Ok(EncodedFrame {
            frame_type,
            payload,
            crc32: checksum,
        })
    }
}

/// Frame decoder with previous-frame state for delta coding.
pub struct FrameDecoder {
    width: u32,
    height: u32,
    previous: Option<Planes>,
}

impl FrameDecoder {
    /// Create a decoder for frames of `width` x `height` RGBA8 pixels.
    pub fn new(width: u32, height: u32) -> Result<Self> {
        validate_dimensions(width, height)?;
        Ok(Self {
            width,
            height,
            previous: None,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Forget the previous frame.
    pub fn reset(&mut self) {
        self.previous = None;
    }

    /// Decode one frame packet into RGBA8 bytes.
    ///
    /// A malformed packet leaves the previous-frame state unchanged.
    pub fn decode(&mut self, frame_type: FrameType, payload: &[u8]) -> Result<Vec<u8>> {
        self.decode_impl(frame_type, payload, None)
    }

    pub(crate) fn decode_checked(
        &mut self,
        frame_type: FrameType,
        payload: &[u8],
        expected_crc: u32,
    ) -> Result<Vec<u8>> {
        self.decode_impl(frame_type, payload, Some(expected_crc))
    }

    fn decode_impl(
        &mut self,
        frame_type: FrameType,
        payload: &[u8],
        expected_crc: Option<u32>,
    ) -> Result<Vec<u8>> {
        let pixels = self.width as usize * self.height as usize;
        let planes = decode_payload(
            self.width,
            self.height,
            frame_type,
            payload,
            self.previous.as_ref(),
        )?;
        let rgba = planes_to_rgba(&planes, pixels)?;
        if let Some(expected) = expected_crc {
            if crc32(&rgba) != expected {
                return Err(Error::Malformed("frame CRC-32 mismatch"));
            }
        }
        self.previous = Some(planes);
        Ok(rgba)
    }
}
