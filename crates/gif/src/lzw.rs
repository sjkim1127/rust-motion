//! GIF's variant of LZW: codes of 3 to 12 bits, packed from the least significant bit.

use std::collections::HashMap;

/// Codes are at most 12 bits wide.
const MAX_CODES: u16 = 4096;

/// Compresses palette indices below `1 << min_code_size`; `min_code_size` is 2 to 8.
pub(crate) fn compress(indices: &[u8], min_code_size: u8) -> Vec<u8> {
    let clear = 1u16 << min_code_size;
    let end = clear + 1;
    let first_width = u32::from(min_code_size) + 1;
    // (code of a string, next index) to the code of the longer string.
    let mut table: HashMap<u32, u16> = HashMap::new();
    let mut width = first_width;
    let mut next = end + 1;
    let mut bits = BitWriter::default();
    bits.push(clear, width);

    let mut rest = indices.iter();
    if let Some(&first) = rest.next() {
        let mut prefix = u16::from(first);
        for &index in rest {
            let key = (u32::from(prefix) << 8) | u32::from(index);
            if let Some(&code) = table.get(&key) {
                prefix = code;
                continue;
            }
            bits.push(prefix, width);
            table.insert(key, next);
            next += 1;
            // A decoder adds each entry one code later than this, so the codes widen only
            // once `next` has passed the limit of the current width.
            if u32::from(next) > (1 << width) && width < 12 {
                width += 1;
            }
            if next == MAX_CODES {
                bits.push(clear, width);
                table.clear();
                width = first_width;
                next = end + 1;
            }
            prefix = u16::from(index);
        }
        bits.push(prefix, width);
        // A decoder adds an entry for this last code too, which can widen the end code.
        if u32::from(next) + 1 > (1 << width) && width < 12 {
            width += 1;
        }
    }
    bits.push(end, width);
    bits.finish()
}

#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    pending: u32,
    count: u32,
}

impl BitWriter {
    fn push(&mut self, code: u16, width: u32) {
        self.pending |= u32::from(code) << self.count;
        self.count += width;
        while self.count >= 8 {
            self.bytes.push(self.pending as u8);
            self.pending >>= 8;
            self.count -= 8;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.count > 0 {
            self.bytes.push(self.pending as u8);
        }
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use weezl::{decode::Decoder, BitOrder};

    use super::compress;

    /// Deterministic noise of indices below `colours`.
    fn noise(length: usize, colours: u32, seed: u32) -> Vec<u8> {
        let mut state = seed.max(1);
        (0..length)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state % colours) as u8
            })
            .collect()
    }

    /// `weezl` is an independent decoder, and `decode_all` fails without an end code.
    fn assert_round_trip(input: &[u8], min_code_size: u8) {
        let data = compress(input, min_code_size);
        let mut output = Vec::new();
        let result = Decoder::new(BitOrder::Lsb, min_code_size)
            .into_vec(&mut output)
            .decode_all(&data);
        let length = input.len();
        assert!(
            result.status.is_ok(),
            "length {length}: {:?}",
            result.status
        );
        assert_eq!(result.consumed_in, data.len(), "length {length}");
        assert!(output == input, "length {length}: the pixels differ");
    }

    #[test]
    fn short_streams_round_trip_across_code_widths() {
        for length in 0..=700 {
            assert_round_trip(&noise(length, 4, length as u32), 2);
        }
    }

    #[test]
    fn streams_that_refill_the_code_table_round_trip() {
        for seed in 1..=60 {
            assert_round_trip(&noise(12_000 + seed as usize * 411, 255, seed), 8);
        }
    }

    #[test]
    fn a_long_run_round_trips() {
        assert_round_trip(&[7; 500_000], 8);
    }
}
