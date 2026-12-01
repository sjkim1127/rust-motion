//! MSB-first bit sink used both for writing and for counting.

pub(crate) trait BitSink {
    /// Append the low `nbits` bits of `value` (MSB first). `nbits <= 32`.
    fn put(&mut self, value: u32, nbits: u32);
}

#[derive(Default)]
pub(crate) struct BitWriter {
    bytes: Vec<u8>,
    acc: u64,
    nacc: u32,
}

impl BitWriter {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Pad with zero bits to a byte boundary and return the bytes.
    pub(crate) fn finish(mut self) -> Vec<u8> {
        if self.nacc > 0 {
            let pad = 8 - self.nacc % 8;
            if pad != 8 {
                self.put(0, pad);
            }
        }
        self.bytes
    }
}

impl BitSink for BitWriter {
    fn put(&mut self, value: u32, nbits: u32) {
        if nbits == 0 {
            return;
        }
        let masked = if nbits == 32 {
            u64::from(value)
        } else {
            u64::from(value) & ((1u64 << nbits) - 1)
        };
        self.acc = (self.acc << nbits) | masked;
        self.nacc += nbits;
        while self.nacc >= 8 {
            self.nacc -= 8;
            self.bytes.push((self.acc >> self.nacc) as u8);
        }
        self.acc &= (1u64 << self.nacc) - 1;
    }
}

#[derive(Default)]
pub(crate) struct BitCounter {
    pub(crate) bits: u32,
}

impl BitSink for BitCounter {
    fn put(&mut self, _value: u32, nbits: u32) {
        self.bits += nbits;
    }
}
