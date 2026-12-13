//! CABAC arithmetic decoding engine (9.3.1.2, 9.3.3.2) and residual block parsing (7.3.5.3.3).

use crate::error::{invalid, Result};
use rust_motion_h264enc::tables::{
    cabac_init_i, cabac_init_pb0, LAST8X8, NUM_CTX, RANGE_LPS, SIG8X8_FRAME, TRANS_LPS,
};

pub(crate) struct Cabac<'a> {
    data: &'a [u8],
    /// Bit position of the next unread bit.
    pos: usize,
    range: u32,
    offset: u32,
    state: [u8; NUM_CTX],
}

impl<'a> Cabac<'a> {
    pub fn new(data: &'a [u8], byte_pos: usize) -> Self {
        Cabac {
            data,
            pos: byte_pos * 8,
            range: 510,
            offset: 0,
            state: [0; NUM_CTX],
        }
    }

    /// Initialise context variables (9.3.1.1) for the slice type and `cabac_init_idc`.
    pub fn init_contexts(&mut self, intra: bool, init_idc: u32, qp: i32) -> Result<()> {
        if !intra && init_idc != 0 {
            return crate::error::unsupported(format!(
                "cabac_init_idc {init_idc} (context init tables are only available for idc 0)"
            ));
        }
        let table = if intra {
            cabac_init_i()
        } else {
            cabac_init_pb0()
        };
        let qp = qp.clamp(0, 51);
        for (i, &(m, n)) in table.iter().enumerate() {
            let pre = (((m as i32 * qp) >> 4) + n as i32).clamp(1, 126);
            self.state[i] = if pre <= 63 {
                ((63 - pre) as u8) << 1
            } else {
                (((pre - 64) as u8) << 1) | 1
            };
        }
        Ok(())
    }

    /// Initialise the decoding engine (9.3.1.2): reads 9 bits.
    pub fn start(&mut self) {
        self.range = 510;
        self.offset = self.read_bits(9);
    }

    pub fn bit_pos(&self) -> usize {
        self.pos
    }

    /// True when the engine has consumed far more bits than the slice contains.
    pub fn overrun(&self) -> bool {
        self.pos > self.data.len() * 8 + 32
    }

    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Restart the engine at a byte position (after I_PCM samples).
    pub fn restart_at(&mut self, byte_pos: usize) {
        self.pos = byte_pos * 8;
        self.start();
    }

    #[inline]
    fn read_bits(&mut self, n: u32) -> u32 {
        let byte = self.pos >> 3;
        let mut v: u32 = 0;
        for i in 0..4 {
            v = (v << 8) | self.data.get(byte + i).copied().unwrap_or(0) as u32;
        }
        let sh = 32 - (self.pos & 7) as u32 - n;
        self.pos += n as usize;
        (v >> sh) & ((1u32 << n) - 1)
    }

    #[inline]
    pub fn decision(&mut self, ctx: usize) -> u32 {
        let s = self.state[ctx];
        let p = (s >> 1) as usize;
        let mps = (s & 1) as u32;
        let lps = RANGE_LPS[p][((self.range >> 6) & 3) as usize] as u32;
        self.range -= lps;
        let bin;
        if self.offset >= self.range {
            bin = 1 - mps;
            self.offset -= self.range;
            self.range = lps;
            let nmps = if p == 0 { 1 - mps } else { mps };
            self.state[ctx] = (TRANS_LPS[p] << 1) | nmps as u8;
        } else {
            bin = mps;
            if p < 62 {
                self.state[ctx] = s + 2;
            }
        }
        if self.range < 256 {
            let sh = self.range.leading_zeros() - 23;
            self.range <<= sh;
            self.offset = (self.offset << sh) | self.read_bits(sh);
        }
        bin
    }

    #[inline]
    pub fn bypass(&mut self) -> u32 {
        self.offset = (self.offset << 1) | self.read_bits(1);
        if self.offset >= self.range {
            self.offset -= self.range;
            1
        } else {
            0
        }
    }

    pub fn terminate(&mut self) -> u32 {
        self.range -= 2;
        if self.offset >= self.range {
            1
        } else {
            if self.range < 256 {
                let sh = self.range.leading_zeros() - 23;
                self.range <<= sh;
                self.offset = (self.offset << sh) | self.read_bits(sh);
            }
            0
        }
    }

    /// k-th order Exp-Golomb bypass suffix.
    fn eg_bypass(&mut self, mut k: u32) -> Result<u32> {
        let mut v = 0u32;
        let mut guard = 0;
        while self.bypass() == 1 {
            v = v.wrapping_add(1 << k);
            k += 1;
            guard += 1;
            if guard > 24 {
                return invalid("Exp-Golomb bypass suffix too long");
            }
        }
        while k > 0 {
            k -= 1;
            v = v.wrapping_add(self.bypass() << k);
        }
        Ok(v)
    }

    pub fn mvd(&mut self, base: usize, sum: u32) -> Result<i32> {
        let inc = if sum < 3 {
            0
        } else if sum > 32 {
            2
        } else {
            1
        };
        if self.decision(base + inc) == 0 {
            return Ok(0);
        }
        let mut a = 1u32;
        const INC: [usize; 8] = [3, 4, 5, 6, 6, 6, 6, 6];
        let mut k = 0;
        while k < 8 {
            if self.decision(base + INC[k]) == 0 {
                break;
            }
            a += 1;
            k += 1;
        }
        if a >= 9 {
            a = a.wrapping_add(self.eg_bypass(3)?);
        }
        if a > 1 << 15 {
            return invalid("mvd out of range");
        }
        Ok(if self.bypass() == 1 {
            -(a as i32)
        } else {
            a as i32
        })
    }

    /// Residual block (7.3.5.3.3) for `cat` 0..=5. `levels[..max]` receives the coefficient
    /// levels in scan order (zero-filled). `cbf_inc` is `None` for 8x8 blocks (no coded_block_flag in
    /// 4:2:0). Returns the number of non-zero coefficients.
    pub fn residual_block(
        &mut self,
        cat: usize,
        max: usize,
        cbf_inc: Option<usize>,
        levels: &mut [i32; 64],
    ) -> Result<usize> {
        const CBF_OFF: [usize; 5] = [0, 4, 8, 12, 16];
        const SIG_OFF: [usize; 5] = [0, 15, 29, 44, 47];
        const ABS_OFF: [usize; 5] = [0, 10, 20, 30, 39];
        levels[..max].fill(0);
        if let Some(inc) = cbf_inc {
            if self.decision(85 + CBF_OFF[cat] + inc) == 0 {
                return Ok(0);
            }
        }
        let (sig_base, last_base, abs_base) = if cat == 5 {
            (402, 417, 426)
        } else {
            (105 + SIG_OFF[cat], 166 + SIG_OFF[cat], 227 + ABS_OFF[cat])
        };
        let mut sig_pos = [0u8; 64];
        let mut n = 0usize;
        let mut i = 0usize;
        let mut last_found = false;
        while i < max - 1 {
            let (si, li) = match cat {
                3 => (i.min(2), i.min(2)),
                5 => (SIG8X8_FRAME[i] as usize, LAST8X8[i] as usize),
                _ => (i, i),
            };
            if self.decision(sig_base + si) == 1 {
                sig_pos[n] = i as u8;
                n += 1;
                if self.decision(last_base + li) == 1 {
                    last_found = true;
                    break;
                }
            }
            i += 1;
        }
        if !last_found {
            sig_pos[n] = (max - 1) as u8;
            n += 1;
        }
        let max_gt1 = if cat == 3 { 3 } else { 4 };
        let mut gt1 = 0usize;
        let mut eq1 = 0usize;
        for j in (0..n).rev() {
            let inc0 = if gt1 != 0 { 0 } else { (1 + eq1).min(4) };
            let mut abs = 1u32;
            if self.decision(abs_base + inc0) == 1 {
                let ctx = abs_base + 5 + gt1.min(max_gt1);
                abs = 2;
                let mut cnt = 1;
                while cnt < 14 && self.decision(ctx) == 1 {
                    abs += 1;
                    cnt += 1;
                }
                if cnt == 14 {
                    abs += self.eg_bypass(0)?;
                }
                gt1 += 1;
            } else {
                eq1 += 1;
            }
            let v = abs as i32;
            if abs > 1 << 20 {
                return invalid("coefficient level out of range");
            }
            levels[sig_pos[j] as usize] = if self.bypass() == 1 { -v } else { v };
        }
        Ok(n)
    }
}
