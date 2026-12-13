//! Residual data parsing and dequantisation (7.3.5.3, 8.5.9 - 8.5.12).

use super::{chroma_qp_for, SliceDecoder};
use crate::cavlc;
use crate::error::Result;
use rust_motion_h264enc::tables::{ZIGZAG4, ZIGZAG8};

/// Scaled (dequantised) transform coefficients of the current macroblock.
pub(crate) struct Coefs {
    /// 4x4 blocks at `blk * 16` (decoding order), 8x8 blocks at `b8 * 64`; raster inside a block.
    pub luma: [i32; 256],
    /// Chroma blocks: `[comp][blk * 16 ..]`, raster inside a block; DC already inserted.
    pub chroma: [[i32; 64]; 2],
}

impl Coefs {
    pub fn new() -> Self {
        Coefs {
            luma: [0; 256],
            chroma: [[0; 64]; 2],
        }
    }
    pub fn clear(&mut self) {
        self.luma = [0; 256];
        self.chroma = [[0; 64]; 2];
    }
}

#[derive(Clone, Copy)]
enum Blk {
    LumaDc,
    Luma { bx: usize, by: usize, ac: bool },
    ChromaDc(usize),
    ChromaAc { comp: usize, bx: usize, by: usize },
    Luma8x8,
}

#[inline]
fn dq4(c: i32, ls: i32, qp: i32) -> i32 {
    let v = c as i64 * ls as i64;
    let r = if qp >= 24 {
        v << (qp / 6 - 4)
    } else {
        (v + (1 << (3 - qp / 6))) >> (4 - qp / 6)
    };
    r.clamp(-(1 << 24), 1 << 24) as i32
}

#[inline]
fn dq8(c: i32, ls: i32, qp: i32) -> i32 {
    let v = c as i64 * ls as i64;
    let r = if qp >= 36 {
        v << (qp / 6 - 6)
    } else {
        (v + (1 << (5 - qp / 6))) >> (6 - qp / 6)
    };
    r.clamp(-(1 << 24), 1 << 24) as i32
}

impl SliceDecoder<'_> {
    fn nz_luma_nb(&self, bx: usize, by: usize) -> (Option<u8>, Option<u8>) {
        let c = self.cur;
        let a = if bx > 0 {
            Some(self.pic.nz[c][by * 4 + bx - 1])
        } else {
            self.nb_mb(-1, 0).map(|m| self.pic.nz[m][by * 4 + 3])
        };
        let b = if by > 0 {
            Some(self.pic.nz[c][(by - 1) * 4 + bx])
        } else {
            self.nb_mb(0, -1).map(|m| self.pic.nz[m][12 + bx])
        };
        (a, b)
    }

    fn nz_chroma_nb(&self, comp: usize, bx: usize, by: usize) -> (Option<u8>, Option<u8>) {
        let c = self.cur;
        let base = 16 + comp * 4;
        let a = if bx > 0 {
            Some(self.pic.nz[c][base + by * 2 + bx - 1])
        } else {
            self.nb_mb(-1, 0).map(|m| self.pic.nz[m][base + by * 2 + 1])
        };
        let b = if by > 0 {
            Some(self.pic.nz[c][base + (by - 1) * 2 + bx])
        } else {
            self.nb_mb(0, -1).map(|m| self.pic.nz[m][base + 2 + bx])
        };
        (a, b)
    }

    fn nc_of(a: Option<u8>, b: Option<u8>) -> i32 {
        match (a, b) {
            (Some(a), Some(b)) => (a as i32 + b as i32 + 1) >> 1,
            (Some(a), None) => a as i32,
            (None, Some(b)) => b as i32,
            _ => 0,
        }
    }

    /// Read one residual block of the given kind; returns the number of non-zero coefficients.
    fn read_block(&mut self, kind: Blk, levels: &mut [i32; 64]) -> Result<usize> {
        let c = self.cur;
        let intra = self.pic.mbs[c].intra();
        if self.cabac.is_some() {
            let unavail = intra as usize;
            let nzc = |v: Option<u8>| v.map_or(unavail, |n| (n != 0) as usize);
            let dcc = |s: &Self, bit: u8| {
                let f = |m: Option<usize>| {
                    m.map_or(unavail, |i| ((s.pic.mbs[i].dc_cbf >> bit) & 1) as usize)
                };
                f(s.nb_mb(-1, 0)) + 2 * f(s.nb_mb(0, -1))
            };
            let (cat, max, inc) = match kind {
                Blk::LumaDc => (0, 16, Some(dcc(self, 0))),
                Blk::Luma { bx, by, ac } => {
                    let (a, b) = self.nz_luma_nb(bx, by);
                    (
                        if ac { 1 } else { 2 },
                        if ac { 15 } else { 16 },
                        Some(nzc(a) + 2 * nzc(b)),
                    )
                }
                Blk::ChromaDc(comp) => (3, 4, Some(dcc(self, 1 + comp as u8))),
                Blk::ChromaAc { comp, bx, by } => {
                    let (a, b) = self.nz_chroma_nb(comp, bx, by);
                    (4, 15, Some(nzc(a) + 2 * nzc(b)))
                }
                Blk::Luma8x8 => (5, 64, None),
            };
            let cb = self
                .cabac
                .as_mut()
                .ok_or_else(|| crate::error::Error::Invalid("cabac".into()))?;
            let n = cb.residual_block(cat, max, inc, levels)?;
            self.store_nz(kind, n);
            return Ok(n);
        }
        let (nc, max) = match kind {
            Blk::LumaDc => {
                let (a, b) = self.nz_luma_nb(0, 0);
                (Self::nc_of(a, b), 16)
            }
            Blk::Luma { bx, by, ac } => {
                let (a, b) = self.nz_luma_nb(bx, by);
                (Self::nc_of(a, b), if ac { 15 } else { 16 })
            }
            Blk::ChromaDc(_) => (-1, 4),
            Blk::ChromaAc { comp, bx, by } => {
                let (a, b) = self.nz_chroma_nb(comp, bx, by);
                (Self::nc_of(a, b), 15)
            }
            Blk::Luma8x8 => return crate::error::invalid("8x8 block requires CABAC path"),
        };
        let n = cavlc::residual_block(&mut self.br, nc, max, levels)?;
        self.store_nz(kind, n);
        Ok(n)
    }

    fn store_nz(&mut self, kind: Blk, n: usize) {
        let c = self.cur;
        match kind {
            Blk::LumaDc => {
                if n > 0 {
                    self.pic.mbs[c].dc_cbf |= 1;
                }
            }
            Blk::Luma { bx, by, .. } => self.pic.nz[c][by * 4 + bx] = n as u8,
            Blk::ChromaDc(comp) => {
                if n > 0 {
                    self.pic.mbs[c].dc_cbf |= 2 << comp;
                }
            }
            Blk::ChromaAc { comp, bx, by } => self.pic.nz[c][16 + comp * 4 + by * 2 + bx] = n as u8,
            Blk::Luma8x8 => {}
        }
    }

    /// Parse and dequantise the residual of the current macroblock into `self.coef`.
    pub(crate) fn parse_residual(&mut self, cbp: u8, intra: bool, i16: bool) -> Result<()> {
        self.coef.clear();
        let qp = self.qp;
        let ly = if intra { 0 } else { 3 };
        let mut levels = [0i32; 64];
        let (bx_of, by_of) = (
            |b: usize| rust_motion_h264enc::tables::BLK4_XY[b].0,
            |b: usize| rust_motion_h264enc::tables::BLK4_XY[b].1,
        );
        if i16 {
            let n = self.read_block(Blk::LumaDc, &mut levels)?;
            let mut dc = [0i32; 16];
            if n > 0 {
                let mut c = [0i32; 16];
                for k in 0..16 {
                    c[ZIGZAG4[k]] = levels[k];
                }
                let f = rust_motion_h264enc::transform::hadamard4(&c);
                let ls = self.ls.ls4[ly][(qp % 6) as usize][0] as i64;
                for i in 0..16 {
                    let v = f[i] as i64 * ls;
                    let r = if qp >= 36 {
                        v << (qp / 6 - 6)
                    } else {
                        (v + (1 << (5 - qp / 6))) >> (6 - qp / 6)
                    };
                    dc[i] = r.clamp(-(1 << 24), 1 << 24) as i32;
                }
            }
            for blk in 0..16 {
                let (x, y) = (bx_of(blk), by_of(blk));
                self.coef.luma[blk * 16] = dc[y * 4 + x];
            }
        }
        if cbp & 15 != 0 {
            if i16 {
                for blk in 0..16 {
                    let (x, y) = (bx_of(blk), by_of(blk));
                    let n = self.read_block(
                        Blk::Luma {
                            bx: x,
                            by: y,
                            ac: true,
                        },
                        &mut levels,
                    )?;
                    if n > 0 {
                        for k in 0..15 {
                            if levels[k] != 0 {
                                let pos = ZIGZAG4[k + 1];
                                self.coef.luma[blk * 16 + pos] =
                                    dq4(levels[k], self.ls.ls4[ly][(qp % 6) as usize][pos], qp);
                            }
                        }
                    }
                }
            } else {
                for b8 in 0..4 {
                    if (cbp >> b8) & 1 == 0 {
                        continue;
                    }
                    if self.t8x8 {
                        self.read_8x8(b8, ly, &mut levels)?;
                    } else {
                        for i in 0..4 {
                            let blk = b8 * 4 + i;
                            let (x, y) = (bx_of(blk), by_of(blk));
                            let n = self.read_block(
                                Blk::Luma {
                                    bx: x,
                                    by: y,
                                    ac: false,
                                },
                                &mut levels,
                            )?;
                            if n > 0 {
                                for k in 0..16 {
                                    if levels[k] != 0 {
                                        let pos = ZIGZAG4[k];
                                        self.coef.luma[blk * 16 + pos] = dq4(
                                            levels[k],
                                            self.ls.ls4[ly][(qp % 6) as usize][pos],
                                            qp,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        let chroma = cbp >> 4;
        if chroma != 0 {
            let mut dcs = [[0i32; 4]; 2];
            for comp in 0..2 {
                let n = self.read_block(Blk::ChromaDc(comp), &mut levels)?;
                if n > 0 {
                    let qpc = chroma_qp_for(qp, self.pps.chroma_qp_index_offset[comp]);
                    let (c0, c1, c2, c3) = (levels[0], levels[1], levels[2], levels[3]);
                    let f = [
                        c0 + c1 + c2 + c3,
                        c0 - c1 + c2 - c3,
                        c0 + c1 - c2 - c3,
                        c0 - c1 - c2 + c3,
                    ];
                    let ls = self.ls.ls4[ly + 1 + comp][(qpc % 6) as usize][0] as i64;
                    for i in 0..4 {
                        let v = ((f[i] as i64 * ls) << (qpc / 6)) >> 5;
                        dcs[comp][i] = v.clamp(-(1 << 24), 1 << 24) as i32;
                    }
                }
            }
            for comp in 0..2 {
                for blk in 0..4 {
                    self.coef.chroma[comp][blk * 16] = dcs[comp][blk];
                }
            }
            if chroma == 2 {
                for comp in 0..2 {
                    let qpc = chroma_qp_for(qp, self.pps.chroma_qp_index_offset[comp]);
                    for blk in 0..4 {
                        let (bx, by) = (blk & 1, blk >> 1);
                        let n = self.read_block(Blk::ChromaAc { comp, bx, by }, &mut levels)?;
                        if n > 0 {
                            for k in 0..15 {
                                if levels[k] != 0 {
                                    let pos = ZIGZAG4[k + 1];
                                    self.coef.chroma[comp][blk * 16 + pos] = dq4(
                                        levels[k],
                                        self.ls.ls4[ly + 1 + comp][(qpc % 6) as usize][pos],
                                        qpc,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// One 8x8 luma block (CABAC: single block; CAVLC: four interleaved 4x4 blocks).
    fn read_8x8(&mut self, b8: usize, ly: usize, levels: &mut [i32; 64]) -> Result<()> {
        let qp = self.qp;
        let lsi = if ly == 0 { 0 } else { 1 };
        let c = self.cur;
        if self.cabac.is_some() {
            let n = self.read_block(Blk::Luma8x8, levels)?;
            if n > 0 {
                for k in 0..64 {
                    if levels[k] != 0 {
                        let pos = ZIGZAG8[k];
                        self.coef.luma[b8 * 64 + pos] =
                            dq8(levels[k], self.ls.ls8[lsi][(qp % 6) as usize][pos], qp);
                    }
                }
            }
            let (qx, qy) = ((b8 & 1) * 2, (b8 >> 1) * 2);
            for dy in 0..2 {
                for dx in 0..2 {
                    self.pic.nz[c][(qy + dy) * 4 + qx + dx] = n.min(255) as u8;
                }
            }
            return Ok(());
        }
        let mut l8 = [0i32; 64];
        for sub in 0..4 {
            let blk = b8 * 4 + sub;
            let (x, y) = rust_motion_h264enc::tables::BLK4_XY[blk];
            self.read_block(
                Blk::Luma {
                    bx: x,
                    by: y,
                    ac: false,
                },
                levels,
            )?;
            for i in 0..16 {
                l8[4 * i + sub] = levels[i];
            }
        }
        for k in 0..64 {
            if l8[k] != 0 {
                let pos = ZIGZAG8[k];
                self.coef.luma[b8 * 64 + pos] =
                    dq8(l8[k], self.ls.ls8[lsi][(qp % 6) as usize][pos], qp);
            }
        }
        Ok(())
    }
}
