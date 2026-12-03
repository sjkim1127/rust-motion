//! Quantisation, rate control and bitstream assembly for one AAC-LC frame.

use crate::bits::{BitCounter, BitSink, BitWriter};
use crate::huffman::{best_codebook, write_band, write_scalefactor_delta, MAX_QUANT};
use crate::mdct::FRAME;

/// Scalefactor-to-step relation of the decoder: `value = q^(4/3) * 2^((sf - SF_OFFSET) / 4)`.
const SF_OFFSET: i32 = 156;
/// Rounding offset of the AAC power-law quantiser.
const ROUND: f64 = 0.4054;
/// Mid/side bands are quantised with a step `2^(-2/4) = 1/sqrt(2)` times finer, which keeps the
/// noise power in L/R equal to the plain L/R case.
const MS_SF_DROP: i32 = 2;
/// Maximum payload of one frame per channel (bits), from the AAC buffer model.
pub(crate) const MAX_FRAME_BITS_PER_CHANNEL: u32 = 6144;

/// One quantised channel (individual_channel_stream).
pub(crate) struct IcsPlan {
    pub(crate) q: Vec<i32>,
    /// Codebook per scale-factor band (0 = zero band).
    pub(crate) cb: Vec<u8>,
    /// Scalefactor per band, meaningful where `cb != 0`.
    pub(crate) sf: Vec<i32>,
    /// One past the last band with a non-zero codebook.
    pub(crate) used_sfb: usize,
}

fn quantize_band(coefs: &[f64], sf: i32, out: &mut [i32]) {
    let step = 2.0f64.powf(f64::from(sf - SF_OFFSET) / 4.0);
    let inv = 1.0 / step;
    for (c, o) in coefs.iter().zip(out.iter_mut()) {
        let a = (c.abs() * inv).powf(0.75) + ROUND;
        let q = if a.is_finite() {
            a.floor().min(f64::from(MAX_QUANT)) as i32
        } else {
            0
        };
        *o = if *c < 0.0 { -q } else { q };
    }
}

/// Quantise a channel. `sfs[b]` is the scalefactor the band `b` is quantised with.
pub(crate) fn plan_channel(coefs: &[f64], offsets: &[usize], sfs: &[i32]) -> IcsPlan {
    let num_sfb = offsets.len() - 1;
    let mut q = vec![0i32; FRAME];
    let mut cb = vec![0u8; num_sfb];
    let mut used_sfb = 0;
    for b in 0..num_sfb {
        let (lo, hi) = (offsets[b], offsets[b + 1]);
        quantize_band(&coefs[lo..hi], sfs[b], &mut q[lo..hi]);
        cb[b] = best_codebook(&q[lo..hi]).0;
        if cb[b] != 0 {
            used_sfb = b + 1;
        }
    }
    IcsPlan {
        q,
        cb,
        sf: sfs.to_vec(),
        used_sfb,
    }
}

fn global_gain(plan: &IcsPlan, max_sfb: usize, fallback: i32) -> u32 {
    let first = (0..max_sfb).find(|&b| plan.cb[b] != 0).map(|b| plan.sf[b]);
    first.unwrap_or(fallback).clamp(0, 255) as u32
}

/// Write `individual_channel_stream`. With `common_window` the `ics_info` is not repeated.
fn write_ics<S: BitSink>(
    sink: &mut S,
    plan: &IcsPlan,
    offsets: &[usize],
    max_sfb: usize,
    common_window: bool,
    fallback_gain: i32,
) {
    let gain = global_gain(plan, max_sfb, fallback_gain);
    sink.put(gain, 8);
    if !common_window {
        write_ics_info(sink, max_sfb);
    }
    // section_data
    let mut b = 0;
    while b < max_sfb {
        let cb = plan.cb[b];
        let mut len = 1;
        while b + len < max_sfb && plan.cb[b + len] == cb {
            len += 1;
        }
        sink.put(u32::from(cb), 4);
        let mut rest = len;
        while rest >= 31 {
            sink.put(31, 5);
            rest -= 31;
        }
        sink.put(rest as u32, 5);
        b += len;
    }
    // scale_factor_data
    let mut last = gain as i32;
    for b in 0..max_sfb {
        if plan.cb[b] != 0 {
            write_scalefactor_delta(sink, plan.sf[b] - last);
            last = plan.sf[b];
        }
    }
    sink.put(0, 1); // pulse_data_present
    sink.put(0, 1); // tns_data_present
    sink.put(0, 1); // gain_control_data_present
    for b in 0..max_sfb {
        if plan.cb[b] != 0 {
            write_band(sink, plan.cb[b], &plan.q[offsets[b]..offsets[b + 1]]);
        }
    }
}

fn write_ics_info<S: BitSink>(sink: &mut S, max_sfb: usize) {
    sink.put(0, 1); // ics_reserved_bit
    sink.put(0, 2); // window_sequence: ONLY_LONG_SEQUENCE
    sink.put(0, 1); // window_shape: sine
    sink.put(max_sfb as u32, 6);
    sink.put(0, 1); // predictor_data_present
}

/// Everything needed to emit one raw data block.
struct Block {
    plans: Vec<IcsPlan>,
    /// Per-band mid/side flags (stereo only).
    ms: Vec<bool>,
    max_sfb: usize,
}

fn write_block<S: BitSink>(sink: &mut S, block: &Block, offsets: &[usize], fallback_gain: i32) {
    if block.plans.len() == 1 {
        sink.put(0, 3); // ID_SCE
        sink.put(0, 4);
        write_ics(
            sink,
            &block.plans[0],
            offsets,
            block.max_sfb,
            false,
            fallback_gain,
        );
    } else {
        sink.put(1, 3); // ID_CPE
        sink.put(0, 4);
        sink.put(1, 1); // common_window
        write_ics_info(sink, block.max_sfb);
        let any_ms = block.ms[..block.max_sfb].iter().any(|&m| m);
        if any_ms {
            sink.put(1, 2);
            for b in 0..block.max_sfb {
                sink.put(u32::from(block.ms[b]), 1);
            }
        } else {
            sink.put(0, 2);
        }
        for plan in &block.plans {
            write_ics(sink, plan, offsets, block.max_sfb, true, fallback_gain);
        }
    }
    sink.put(7, 3); // ID_END
}

/// Per-band mid/side decision from a bit-cost proxy (sum of |x|^0.75).
fn decide_ms(left: &[f64], right: &[f64], offsets: &[usize]) -> Vec<bool> {
    let num_sfb = offsets.len() - 1;
    let finer_step_penalty = 2.0f64.powf(0.375);
    (0..num_sfb)
        .map(|b| {
            let (lo, hi) = (offsets[b], offsets[b + 1]);
            let mut lr = 0.0;
            let mut ms = 0.0;
            for i in lo..hi {
                let (l, r) = (left[i], right[i]);
                lr += l.abs().powf(0.75) + r.abs().powf(0.75);
                ms += ((l + r) * 0.5).abs().powf(0.75) + ((l - r) * 0.5).abs().powf(0.75);
            }
            ms * finer_step_penalty < lr
        })
        .collect()
}

pub(crate) struct FrameEncoder {
    pub(crate) offsets: &'static [usize],
    pub(crate) channels: usize,
}

impl FrameEncoder {
    fn build(&self, spectra: &[Vec<f64>], ms: &[bool], base_sf: i32) -> Block {
        let num_sfb = self.offsets.len() - 1;
        let sfs: Vec<i32> = (0..num_sfb)
            .map(|b| {
                if ms[b] {
                    (base_sf - MS_SF_DROP).max(0)
                } else {
                    base_sf
                }
            })
            .collect();
        let plans: Vec<IcsPlan> = spectra
            .iter()
            .map(|s| plan_channel(s, self.offsets, &sfs))
            .collect();
        let max_sfb = plans.iter().map(|p| p.used_sfb).max().unwrap_or(0);
        Block {
            plans,
            ms: ms.to_vec(),
            max_sfb,
        }
    }

    fn cost(&self, block: &Block, base_sf: i32) -> u32 {
        let mut counter = BitCounter::default();
        write_block(&mut counter, block, self.offsets, base_sf);
        counter.bits
    }

    /// Encode one frame of per-channel MDCT spectra into a raw access unit whose size is at
    /// most `budget_bits` when achievable. Returns `(bytes, bits_used)`.
    pub(crate) fn encode(&self, spectra: &[Vec<f64>], budget_bits: u32) -> (Vec<u8>, u32) {
        let num_sfb = self.offsets.len() - 1;
        let ms = if self.channels == 2 {
            decide_ms(&spectra[0], &spectra[1], self.offsets)
        } else {
            vec![false; num_sfb]
        };
        let coded: Vec<Vec<f64>> = if self.channels == 2 {
            let mut l = spectra[0].clone();
            let mut r = spectra[1].clone();
            for b in 0..num_sfb {
                if ms[b] {
                    for i in self.offsets[b]..self.offsets[b + 1] {
                        let (a, c) = (spectra[0][i], spectra[1][i]);
                        l[i] = (a + c) * 0.5;
                        r[i] = (a - c) * 0.5;
                    }
                }
            }
            vec![l, r]
        } else {
            vec![spectra[0].clone()]
        };

        // Below `min_sf` the largest coefficient would exceed the codable magnitude and be
        // clipped, which makes the bit count meaningless and the output wrong.
        let peak = coded
            .iter()
            .flat_map(|c| c.iter())
            .fold(0.0f64, |m, v| m.max(v.abs()));
        let min_sf = if peak > 0.0 {
            let step = peak / (f64::from(MAX_QUANT) - ROUND).powf(4.0 / 3.0);
            (SF_OFFSET + (4.0 * step.log2()).ceil() as i32 + MS_SF_DROP).clamp(0, 255)
        } else {
            0
        };
        // Smallest base scalefactor whose frame fits the budget (bits are non-increasing in sf).
        let (mut lo, mut hi) = (min_sf, 255i32);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let block = self.build(&coded, &ms, mid);
            if self.cost(&block, mid) + 7 <= budget_bits {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        let block = self.build(&coded, &ms, lo);
        let mut writer = BitWriter::new();
        write_block(&mut writer, &block, self.offsets, lo);
        let mut counter = BitCounter::default();
        write_block(&mut counter, &block, self.offsets, lo);
        (writer.finish(), counter.bits)
    }
}
