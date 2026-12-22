//! MSB-first bit writer and reader for the RMLC frame payload.

use crate::error::{Error, Result};

/// Number of bits used for the per-row Rice parameter (`k` is 0..=10).
pub(crate) const K_BITS: u8 = 4;
/// Largest Rice parameter accepted by the v1 bitstream.
pub(crate) const MAX_RICE_K: u8 = 10;

pub(crate) struct BitWriter {
    bytes: Vec<u8>,
    current: u8,
    used: u8,
}

impl BitWriter {
    pub(crate) fn new() -> Self {
        Self {
            bytes: Vec::new(),
            current: 0,
            used: 0,
        }
    }

    fn write_bit(&mut self, bit: bool) {
        self.current = (self.current << 1) | u8::from(bit);
        self.used += 1;
        if self.used == 8 {
            self.bytes.push(self.current);
            self.current = 0;
            self.used = 0;
        }
    }

    /// Write `count` low bits of `value`, most significant bit first. `count` must be <= 32.
    pub(crate) fn write_bits(&mut self, value: u32, count: u8) {
        debug_assert!(count <= 32);
        for shift in (0..count).rev() {
            self.write_bit((value >> shift) & 1 != 0);
        }
    }

    /// Write a unary quotient followed by `k` remainder bits (MSB first).
    pub(crate) fn write_rice(&mut self, value: u32, k: u8) {
        debug_assert!(k <= MAX_RICE_K);
        let quotient = value >> k;
        for _ in 0..quotient {
            self.write_bit(false);
        }
        self.write_bit(true);
        if k > 0 {
            let mask = (1u32 << k) - 1;
            self.write_bits(value & mask, k);
        }
    }

    /// Flush the final partial byte with zero padding.
    pub(crate) fn finish(mut self) -> Vec<u8> {
        if self.used > 0 {
            self.current <<= 8 - self.used;
            self.bytes.push(self.current);
        }
        self.bytes
    }
}

pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
}

impl<'a> BitReader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0 }
    }

    fn remaining_bits(&self) -> usize {
        self.data.len() * 8 - self.bit_pos
    }

    fn read_bit(&mut self) -> Result<bool> {
        if self.bit_pos >= self.data.len() * 8 {
            return Err(Error::Malformed("truncated frame payload"));
        }
        let byte = self.data[self.bit_pos >> 3];
        let bit = (byte >> (7 - (self.bit_pos & 7))) & 1 != 0;
        self.bit_pos += 1;
        Ok(bit)
    }

    /// Read `count` bits (<= 32) into the low bits of the returned value.
    pub(crate) fn read_bits(&mut self, count: u8) -> Result<u32> {
        if count > 32 {
            return Err(Error::Malformed("bit field wider than 32 bits"));
        }
        let mut value = 0u32;
        for _ in 0..count {
            value = (value << 1) | u32::from(self.read_bit()?);
        }
        Ok(value)
    }

    pub(crate) fn read_rice(&mut self, k: u8) -> Result<u32> {
        if k > MAX_RICE_K {
            return Err(Error::Malformed("Rice parameter exceeds the v1 maximum"));
        }
        let mut quotient = 0u32;
        loop {
            if self.read_bit()? {
                break;
            }
            quotient = quotient
                .checked_add(1)
                .ok_or(Error::Malformed("Rice unary quotient overflow"))?;
            // A valid residual never needs a quotient this large; stop early so malformed
            // streams cannot spin or shift out of range.
            if quotient > 2041 {
                return Err(Error::Malformed("Rice unary quotient out of range"));
            }
        }
        let remainder = if k == 0 { 0 } else { self.read_bits(k)? };
        quotient
            .checked_shl(u32::from(k))
            .and_then(|high| high.checked_add(remainder))
            .ok_or(Error::Malformed("Rice value overflow"))
    }

    /// Verify that only zero padding bits (< 8) remain after the last symbol.
    pub(crate) fn finish(mut self) -> Result<()> {
        let remaining = self.remaining_bits();
        if remaining >= 8 {
            return Err(Error::Malformed("trailing bytes after frame payload"));
        }
        while self.bit_pos < self.data.len() * 8 {
            if self.read_bit()? {
                return Err(Error::Malformed("non-zero padding bits in frame payload"));
            }
        }
        Ok(())
    }
}
