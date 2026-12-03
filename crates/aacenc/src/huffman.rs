//! AAC spectral and scale-factor Huffman coding.
//!
//! Index conventions (ISO/IEC 14496-3, 4.A.1):
//! * codebooks 1/2: quads of values in -1..=1, index `27a + 9b + 3c + d` with each value offset by +1;
//! * codebooks 3/4: quads of magnitudes 0..=2, index `27a + 9b + 3c + d`, sign bits follow;
//! * codebooks 5/6: pairs in -4..=4, index `9a + b` with each value offset by +4;
//! * codebooks 7/8: pairs of magnitudes 0..=7, index `8a + b`, sign bits follow;
//! * codebooks 9/10: pairs of magnitudes 0..=12, index `13a + b`, sign bits follow;
//! * codebook 11: pairs of magnitudes 0..=16 (16 = escape), index `17a + b`, sign bits, then
//!   the escape suffixes of the first and second value.

use crate::bits::BitSink;
use crate::tables::*;

/// Largest magnitude representable with codebook 11 and an escape suffix.
pub(crate) const MAX_QUANT: i32 = 8191;

struct Codebook {
    lens: &'static [u8],
    codes: &'static [u32],
    /// Number of values per codeword (4 for quads, 2 for pairs).
    dim: usize,
    unsigned: bool,
    /// Largest magnitude directly representable.
    max: i32,
}

const BOOKS: [Codebook; 11] = [
    Codebook {
        lens: &SPECTRUM_CODEBOOK1_LENS,
        codes: &SPECTRUM_CODEBOOK1_CODES,
        dim: 4,
        unsigned: false,
        max: 1,
    },
    Codebook {
        lens: &SPECTRUM_CODEBOOK2_LENS,
        codes: &SPECTRUM_CODEBOOK2_CODES,
        dim: 4,
        unsigned: false,
        max: 1,
    },
    Codebook {
        lens: &SPECTRUM_CODEBOOK3_LENS,
        codes: &SPECTRUM_CODEBOOK3_CODES,
        dim: 4,
        unsigned: true,
        max: 2,
    },
    Codebook {
        lens: &SPECTRUM_CODEBOOK4_LENS,
        codes: &SPECTRUM_CODEBOOK4_CODES,
        dim: 4,
        unsigned: true,
        max: 2,
    },
    Codebook {
        lens: &SPECTRUM_CODEBOOK5_LENS,
        codes: &SPECTRUM_CODEBOOK5_CODES,
        dim: 2,
        unsigned: false,
        max: 4,
    },
    Codebook {
        lens: &SPECTRUM_CODEBOOK6_LENS,
        codes: &SPECTRUM_CODEBOOK6_CODES,
        dim: 2,
        unsigned: false,
        max: 4,
    },
    Codebook {
        lens: &SPECTRUM_CODEBOOK7_LENS,
        codes: &SPECTRUM_CODEBOOK7_CODES,
        dim: 2,
        unsigned: true,
        max: 7,
    },
    Codebook {
        lens: &SPECTRUM_CODEBOOK8_LENS,
        codes: &SPECTRUM_CODEBOOK8_CODES,
        dim: 2,
        unsigned: true,
        max: 7,
    },
    Codebook {
        lens: &SPECTRUM_CODEBOOK9_LENS,
        codes: &SPECTRUM_CODEBOOK9_CODES,
        dim: 2,
        unsigned: true,
        max: 12,
    },
    Codebook {
        lens: &SPECTRUM_CODEBOOK10_LENS,
        codes: &SPECTRUM_CODEBOOK10_CODES,
        dim: 2,
        unsigned: true,
        max: 12,
    },
    Codebook {
        lens: &SPECTRUM_CODEBOOK11_LENS,
        codes: &SPECTRUM_CODEBOOK11_CODES,
        dim: 2,
        unsigned: true,
        max: 16,
    },
];

fn index_of(book: &Codebook, group: &[i32], cb: u8) -> usize {
    if book.dim == 4 {
        if book.unsigned {
            group
                .iter()
                .fold(0usize, |acc, &v| acc * 3 + v.unsigned_abs() as usize)
        } else {
            group
                .iter()
                .fold(0usize, |acc, &v| acc * 3 + (v + 1) as usize)
        }
    } else if cb <= 6 {
        group
            .iter()
            .fold(0usize, |acc, &v| acc * 9 + (v + 4) as usize)
    } else {
        let base = match cb {
            7 | 8 => 8,
            9 | 10 => 13,
            _ => 17,
        };
        group.iter().fold(0usize, |acc, &v| {
            acc * base + (v.unsigned_abs() as usize).min(book.max as usize)
        })
    }
}

fn put_escape<S: BitSink>(sink: &mut S, magnitude: u32) {
    // magnitude >= 16: `n` ones, a zero, then `n + 4` bits of (magnitude - 2^(n+4)).
    let msb = 31 - magnitude.leading_zeros();
    let n = msb - 4;
    for _ in 0..n {
        sink.put(1, 1);
    }
    sink.put(0, 1);
    sink.put(magnitude - (1 << msb), msb);
}

/// Write one section band of quantised values with codebook `cb` (1..=11).
/// `q.len()` must be a multiple of the codebook dimension and every magnitude must be
/// representable (see [`fits`]).
pub(crate) fn write_band<S: BitSink>(sink: &mut S, cb: u8, q: &[i32]) {
    let book = &BOOKS[usize::from(cb) - 1];
    for group in q.chunks_exact(book.dim) {
        let idx = index_of(book, group, cb);
        sink.put(book.codes[idx], u32::from(book.lens[idx]));
        if book.unsigned {
            for &v in group {
                if v != 0 {
                    sink.put(u32::from(v < 0), 1);
                }
            }
        }
        if cb == 11 {
            for &v in group {
                if v.unsigned_abs() >= 16 {
                    put_escape(sink, v.unsigned_abs());
                }
            }
        }
    }
}

/// Whether every magnitude in `q` can be coded with codebook `cb`.
fn fits(cb: u8, max_abs: i32) -> bool {
    if cb == 11 {
        max_abs <= MAX_QUANT
    } else {
        max_abs <= BOOKS[usize::from(cb) - 1].max
    }
}

/// Exact bit cost of [`write_band`].
fn band_cost(cb: u8, q: &[i32]) -> u32 {
    let book = &BOOKS[usize::from(cb) - 1];
    let mut bits = 0u32;
    for group in q.chunks_exact(book.dim) {
        let idx = index_of(book, group, cb);
        bits += u32::from(book.lens[idx]);
        if book.unsigned {
            bits += group.iter().filter(|&&v| v != 0).count() as u32;
        }
        if cb == 11 {
            for &v in group {
                if v.unsigned_abs() >= 16 {
                    let msb = 31 - v.unsigned_abs().leading_zeros();
                    bits += (msb - 4) + 1 + msb;
                }
            }
        }
    }
    bits
}

/// Cheapest codebook for a band. Returns `(0, 0)` for an all-zero band.
pub(crate) fn best_codebook(q: &[i32]) -> (u8, u32) {
    let max_abs = q.iter().map(|v| v.abs()).max().unwrap_or(0);
    if max_abs == 0 {
        return (0, 0);
    }
    let mut best = (0u8, u32::MAX);
    for cb in 1..=11u8 {
        if !fits(cb, max_abs) {
            continue;
        }
        let bits = band_cost(cb, q);
        if bits < best.1 {
            best = (cb, bits);
        }
    }
    best
}

/// Write the scale-factor delta (-60..=60).
pub(crate) fn write_scalefactor_delta<S: BitSink>(sink: &mut S, delta: i32) {
    let idx = (delta.clamp(-60, 60) + 60) as usize;
    sink.put(SCF_CODEBOOK_CODES[idx], u32::from(SCF_CODEBOOK_LENS[idx]));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::{BitCounter, BitWriter};

    #[test]
    fn counter_matches_writer_for_every_codebook() {
        let q: Vec<i32> = (0..16).map(|i| (i % 3) - 1).collect();
        for cb in 1..=11u8 {
            let mut counter = BitCounter::default();
            write_band(&mut counter, cb, &q);
            assert_eq!(counter.bits, band_cost(cb, &q), "cb {cb}");
        }
        let big = [20, -3, 300, 0, 17, -5, 8191, 1];
        let mut counter = BitCounter::default();
        write_band(&mut counter, 11, &big);
        assert_eq!(counter.bits, band_cost(11, &big));
        let mut w = BitWriter::new();
        write_band(&mut w, 11, &big);
        assert!(!w.finish().is_empty());
    }

    #[test]
    fn codebook_prefix_free_sanity() {
        // Each table must have a unique (length, code) pair: cheap check that no table was
        // truncated or misaligned when transcribed.
        for (i, book) in BOOKS.iter().enumerate() {
            assert_eq!(book.lens.len(), book.codes.len());
            let mut seen = std::collections::HashSet::new();
            for (l, c) in book.lens.iter().zip(book.codes) {
                assert!(
                    seen.insert((*l, *c)),
                    "duplicate code in codebook {}",
                    i + 1
                );
            }
        }
    }
}
