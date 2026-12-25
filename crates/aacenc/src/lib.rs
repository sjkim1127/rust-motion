//! Pure-Rust AAC-LC encoder.
//!
//! Produces raw AAC access units (one per 1024 samples per channel, no ADTS) and the matching
//! MPEG-4 `AudioSpecificConfig`, ready for an MP4 `esds` descriptor.
//!
//! Scope: AAC-LC, long blocks only (no window switching), sine window, no TNS / PNS / LTP / SBR,
//! mono or stereo (per-band mid/side), sample rates 96000 – 7350 Hz. Rate control picks one
//! scalefactor per frame so the frame fits the requested bitrate; there is no psychoacoustic
//! model, so bits are spent to minimise uniform quantisation error.
//!
//! Timing: the encoder's first block overlaps with silence, so a decoder's output is delayed by
//! [`PRIMING_SAMPLES`] samples relative to the input (the same convention as other AAC
//! encoders that write no edit list). [`AacEncoder::flush`] emits one extra packet so that the
//! final input samples are fully reconstructed.
//!
//! Licensing: all code is `MIT OR Apache-2.0` except `src/tables.rs` (MPL-2.0 data).

mod bits;
mod frame;
mod huffman;
mod mdct;
mod tables;

use rust_motion_media_core::EncodedPacket;

use frame::{FrameEncoder, MAX_FRAME_BITS_PER_CHANNEL};
use mdct::{Mdct, FRAME};

/// Samples per channel in one AAC frame.
pub const FRAME_SAMPLES: usize = FRAME;
/// Decoder output delay (samples per channel) caused by the first overlap block.
pub const PRIMING_SAMPLES: usize = FRAME;
/// `stream_index` stamped on emitted packets, matching the platform AAC encoder.
pub const AUDIO_STREAM_INDEX: u32 = 1;

/// Scale between this MDCT's coefficients and the AAC decoder's spectral domain.
const COEF_GAIN: f64 = 4.0;

/// Errors from [`AacEncoder`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AacError {
    #[error("unsupported AAC sample rate {0} Hz (supported: 96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350)")]
    UnsupportedSampleRate(u32),
    #[error("unsupported AAC channel count {0} (supported: 1 or 2)")]
    UnsupportedChannels(u16),
    #[error("invalid AAC bitrate {0} bps (must be between 8000 and 960000 bps per channel pair)")]
    InvalidBitrate(u32),
    #[error("PCM sample count {samples} is not a multiple of the channel count {channels}")]
    MisalignedPcm { samples: usize, channels: usize },
}

const SAMPLE_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

fn offsets_for(sample_rate_index: usize) -> &'static [usize] {
    use tables::*;
    match sample_rate_index {
        0 | 1 => &SWB_OFFSET_96K_LONG,
        2 => &SWB_OFFSET_64K_LONG,
        3 | 4 => &SWB_OFFSET_48K_LONG,
        5 => &SWB_OFFSET_32K_LONG,
        6 | 7 => &SWB_OFFSET_24K_LONG,
        8..=10 => &SWB_OFFSET_16K_LONG,
        _ => &SWB_OFFSET_8K_LONG,
    }
}

/// AAC-LC encoder for interleaved `f32` PCM in `-1.0..=1.0`.
pub struct AacEncoder {
    sample_rate: u32,
    channels: usize,
    target_frame_bits: u32,
    reservoir: i64,
    mdct: Mdct,
    frame: FrameEncoder,
    /// Last 1024 samples of each channel (overlap half of the next block).
    prev: Vec<Vec<f32>>,
    /// Samples not yet forming a full frame, per channel.
    pending: Vec<Vec<f32>>,
    next_pts: i64,
    /// Whether real samples were fed since construction / the last flush.
    dirty: bool,
    asc: Vec<u8>,
}

impl AacEncoder {
    /// Create an encoder for `sample_rate` Hz, `channels` (1 or 2) and a target of
    /// `bitrate_bps` bits per second for the whole stream.
    pub fn new(sample_rate: u32, channels: u16, bitrate_bps: u32) -> Result<Self, AacError> {
        let sample_rate_index = SAMPLE_RATES
            .iter()
            .position(|&r| r == sample_rate)
            .ok_or(AacError::UnsupportedSampleRate(sample_rate))?;
        if !(1..=2).contains(&channels) {
            return Err(AacError::UnsupportedChannels(channels));
        }
        if !(8_000..=960_000).contains(&bitrate_bps) {
            return Err(AacError::InvalidBitrate(bitrate_bps));
        }
        let ch = usize::from(channels);
        let target_frame_bits = (u64::from(bitrate_bps) * FRAME as u64 / u64::from(sample_rate))
            .min(u64::from(MAX_FRAME_BITS_PER_CHANNEL) * ch as u64)
            as u32;
        // AudioSpecificConfig: objectType(5)=2 (LC), samplingFrequencyIndex(4),
        // channelConfiguration(4), frameLengthFlag/dependsOnCoreCoder/extensionFlag (3)=0.
        let asc_bits: u16 = (2 << 11) | ((sample_rate_index as u16) << 7) | (channels << 3);
        Ok(Self {
            sample_rate,
            channels: ch,
            target_frame_bits,
            reservoir: 0,
            mdct: Mdct::new(),
            frame: FrameEncoder {
                offsets: offsets_for(sample_rate_index),
                channels: ch,
            },
            prev: vec![vec![0.0; FRAME]; ch],
            pending: vec![Vec::new(); ch],
            next_pts: 0,
            dirty: false,
            asc: asc_bits.to_be_bytes().to_vec(),
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels as u16
    }

    /// MPEG-4 `AudioSpecificConfig` bytes for the MP4 `esds` descriptor.
    pub fn audio_specific_config(&self) -> Vec<u8> {
        self.asc.clone()
    }

    /// Feed interleaved samples (`frames * channels` values) and drain complete AAC packets.
    /// Non-finite samples are treated as silence and values are clamped to `-1.0..=1.0`.
    pub fn encode_interleaved_f32(
        &mut self,
        samples: &[f32],
    ) -> Result<Vec<EncodedPacket>, AacError> {
        if !samples.len().is_multiple_of(self.channels) {
            return Err(AacError::MisalignedPcm {
                samples: samples.len(),
                channels: self.channels,
            });
        }
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        self.dirty = true;
        for frame in samples.chunks_exact(self.channels) {
            for (c, &s) in frame.iter().enumerate() {
                let s = if s.is_finite() {
                    s.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                self.pending[c].push(s);
            }
        }
        let mut out = Vec::new();
        let mut cursor = 0;
        while self.pending[0].len() - cursor >= FRAME {
            let new: Vec<Vec<f32>> = self
                .pending
                .iter()
                .map(|p| p[cursor..cursor + FRAME].to_vec())
                .collect();
            cursor += FRAME;
            out.push(self.encode_block(new));
        }
        if cursor > 0 {
            // Drain once after the loop so draining is O(n) instead of O(n^2).
            for p in &mut self.pending {
                if cursor >= p.len() {
                    p.clear();
                } else {
                    p.drain(..cursor);
                }
            }
        }
        Ok(out)
    }

    /// Zero-pad a partial frame and emit the trailing packets so that every input sample is
    /// reconstructed by a decoder. Emits nothing when no samples were fed since the last flush.
    pub fn flush(&mut self) -> Result<Vec<EncodedPacket>, AacError> {
        if !self.dirty {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        if !self.pending[0].is_empty() {
            let new: Vec<Vec<f32>> = self
                .pending
                .iter_mut()
                .map(|p| {
                    let mut v = std::mem::take(p);
                    v.resize(FRAME, 0.0);
                    v
                })
                .collect();
            out.push(self.encode_block(new));
        }
        // One more block of silence completes the overlap of the final frame.
        out.push(self.encode_block(vec![vec![0.0; FRAME]; self.channels]));
        for p in &mut self.prev {
            p.fill(0.0);
        }
        self.dirty = false;
        Ok(out)
    }

    fn encode_block(&mut self, new: Vec<Vec<f32>>) -> EncodedPacket {
        let mut spectra = Vec::with_capacity(self.channels);
        let mut block = vec![0.0f32; 2 * FRAME];
        for c in 0..self.channels {
            block[..FRAME].copy_from_slice(&self.prev[c]);
            block[FRAME..].copy_from_slice(&new[c]);
            let mut coefs = vec![0.0f64; FRAME];
            self.mdct.forward(&block, &mut coefs);
            for v in &mut coefs {
                *v *= COEF_GAIN;
            }
            spectra.push(coefs);
        }
        self.prev = new;

        let max_bits = i64::from(MAX_FRAME_BITS_PER_CHANNEL) * self.channels as i64 - 32;
        let budget = (i64::from(self.target_frame_bits) + self.reservoir).clamp(64, max_bits);
        let (data, used) = self.frame.encode(&spectra, budget as u32);
        // Carry unused bits (at most one extra frame's worth); never go into debt beyond that.
        self.reservoir = (budget - i64::from(used)).clamp(0, i64::from(self.target_frame_bits));

        let pts = self.next_pts;
        self.next_pts += FRAME as i64;
        EncodedPacket {
            stream_index: AUDIO_STREAM_INDEX,
            data,
            pts,
            dts: pts,
            duration: FRAME as i64,
            is_keyframe: true,
        }
    }
}
