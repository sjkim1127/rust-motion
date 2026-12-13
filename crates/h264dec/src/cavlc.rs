//! CAVLC residual block parsing (9.2).

use crate::error::{invalid, Result};
use rust_motion_bitstream::BitReader;
use rust_motion_h264enc::tables::{
    COEFF_TOKEN_CDC_CODE, COEFF_TOKEN_CDC_LEN, COEFF_TOKEN_CODE, COEFF_TOKEN_LEN, RUN_BEFORE,
    TOTAL_ZEROS, TOTAL_ZEROS_CDC,
};
use std::sync::OnceLock;

/// 16-bit window lookup: entry = len | total_coeff << 8 | trailing_ones << 16 (0 = invalid).
struct Luts {
    coeff_token: [Vec<u32>; 3],
}

fn luts() -> &'static Luts {
    static L: OnceLock<Luts> = OnceLock::new();
    L.get_or_init(|| {
        let mut ct: [Vec<u32>; 3] = [vec![0; 65536], vec![0; 65536], vec![0; 65536]];
        for t in 0..3 {
            for tc in 0..=16usize {
                for t1 in 0..4usize {
                    let len = COEFF_TOKEN_LEN[t][tc][t1] as u32;
                    if len == 0 {
                        continue;
                    }
                    let code = COEFF_TOKEN_CODE[t][tc][t1] as u32;
                    let lo = (code << (16 - len)) as usize;
                    let hi = ((code + 1) << (16 - len)) as usize;
                    let e = len | (tc as u32) << 8 | (t1 as u32) << 16;
                    for slot in &mut ct[t][lo..hi.min(65536)] {
                        *slot = e;
                    }
                }
            }
        }
        Luts { coeff_token: ct }
    })
}

fn coeff_token(r: &mut BitReader, nc: i32) -> Result<(usize, usize)> {
    if nc >= 8 {
        let v = r.read_bits(6)?;
        return if v == 3 {
            Ok((0, 0))
        } else {
            let (tc, t1) = ((v >> 2) as usize + 1, (v & 3) as usize);
            if t1 > tc.min(3) {
                invalid("invalid coeff_token")
            } else {
                Ok((tc, t1))
            }
        };
    }
    if nc < 0 {
        let w = r.peek(8);
        for tc in 0..5usize {
            for t1 in 0..4usize {
                let len = COEFF_TOKEN_CDC_LEN[tc][t1] as u32;
                if len > 0 && w >> (8 - len) == COEFF_TOKEN_CDC_CODE[tc][t1] as u32 {
                    r.skip(len as usize)?;
                    return Ok((tc, t1));
                }
            }
        }
        return invalid("invalid chroma DC coeff_token");
    }
    let t = match nc {
        0..=1 => 0,
        2..=3 => 1,
        _ => 2,
    };
    let e = luts().coeff_token[t][r.peek(16) as usize];
    if e == 0 {
        return invalid("invalid coeff_token");
    }
    r.skip((e & 0xff) as usize)?;
    Ok((((e >> 8) & 0xff) as usize, (e >> 16) as usize))
}

/// Parse one residual block. `levels[..max_coeff]` receives the levels in scan order. Returns TotalCoeff.
pub(crate) fn residual_block(
    r: &mut BitReader,
    nc: i32,
    max_coeff: usize,
    levels: &mut [i32; 64],
) -> Result<usize> {
    levels[..max_coeff].fill(0);
    let (tc, t1) = coeff_token(r, nc)?;
    if tc == 0 {
        return Ok(0);
    }
    if tc > max_coeff {
        return invalid("TotalCoeff exceeds block size");
    }
    let mut lv = [0i32; 16];
    let mut suffix_len: u32 = if tc > 10 && t1 < 3 { 1 } else { 0 };
    for i in 0..tc {
        if i < t1 {
            lv[i] = 1 - 2 * r.read_bits(1)? as i32;
            continue;
        }
        let mut prefix = 0u32;
        while r.read_bits(1)? == 0 {
            prefix += 1;
            if prefix > 32 {
                return invalid("level_prefix too long");
            }
        }
        let mut code = (prefix.min(15) << suffix_len) as i32;
        if suffix_len > 0 || prefix >= 14 {
            let size = if prefix == 14 && suffix_len == 0 {
                4
            } else if prefix >= 15 {
                prefix - 3
            } else {
                suffix_len
            };
            if size > 0 {
                if size > 28 {
                    return invalid("level_suffix too long");
                }
                code += r.read_bits(size)? as i32;
            }
        }
        if prefix >= 15 && suffix_len == 0 {
            code += 15;
        }
        if prefix >= 16 {
            code += (1i32 << (prefix - 3)) - 4096;
        }
        if i == t1 && t1 < 3 {
            code += 2;
        }
        let level = if code & 1 == 0 {
            (code + 2) >> 1
        } else {
            (-code - 1) >> 1
        };
        lv[i] = level;
        if suffix_len == 0 {
            suffix_len = 1;
        }
        if level.abs() > (3 << (suffix_len - 1)) && suffix_len < 6 {
            suffix_len += 1;
        }
    }
    let mut zeros_left = if tc < max_coeff {
        total_zeros(r, tc, max_coeff)?
    } else {
        0
    };
    if tc + zeros_left > max_coeff {
        return invalid("total_zeros exceeds block size");
    }
    // Place coefficients from the highest scan position downwards.
    let mut pos = tc + zeros_left;
    for i in 0..tc {
        pos -= 1;
        levels[pos] = lv[i];
        if i + 1 < tc && zeros_left > 0 {
            let run = run_before(r, zeros_left)?;
            if run > zeros_left {
                return invalid("run_before exceeds zeros_left");
            }
            zeros_left -= run;
            pos -= run;
        }
    }
    Ok(tc)
}

fn total_zeros(r: &mut BitReader, tc: usize, max_coeff: usize) -> Result<usize> {
    if max_coeff == 4 {
        let w = r.peek(3);
        for (tz, &(len, code)) in TOTAL_ZEROS_CDC[tc - 1].iter().enumerate() {
            if len > 0 && w >> (3 - len as u32) == code as u32 {
                r.skip(len as usize)?;
                return Ok(tz);
            }
        }
        return invalid("invalid total_zeros");
    }
    let w = r.peek(9);
    for (tz, &(len, code)) in TOTAL_ZEROS[tc - 1].iter().enumerate() {
        if len > 0 && w >> (9 - len as u32) == code as u32 {
            r.skip(len as usize)?;
            return Ok(tz);
        }
    }
    invalid("invalid total_zeros")
}

fn run_before(r: &mut BitReader, zeros_left: usize) -> Result<usize> {
    let w = r.peek(11);
    for (rb, &(len, code)) in RUN_BEFORE[zeros_left.min(7) - 1].iter().enumerate() {
        if len > 0 && w >> (11 - len as u32) == code as u32 {
            r.skip(len as usize)?;
            return Ok(rb);
        }
    }
    invalid("invalid run_before")
}
