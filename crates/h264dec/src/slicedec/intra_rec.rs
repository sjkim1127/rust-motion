//! Intra prediction and residual reconstruction (8.3, 8.5).

use super::{Mt, SliceDecoder};
use crate::error::{ensure, Result};
use rust_motion_h264enc::intra::{filter8, pred16x16, pred4x4, pred8x8, pred_chroma, Edge4, Edge8};
use rust_motion_h264enc::tables::BLK4_XY;
use rust_motion_h264enc::transform::{idct4, idct8};

fn nonzero<const N: usize>(d: &[i32]) -> bool {
    d[..N].iter().any(|&v| v != 0)
}

pub(crate) fn add4(plane: &mut [u8], stride: usize, x: usize, y: usize, r: &[i32; 16]) {
    for j in 0..4 {
        let row = &mut plane[(y + j) * stride + x..(y + j) * stride + x + 4];
        for i in 0..4 {
            row[i] = (row[i] as i32 + r[j * 4 + i]).clamp(0, 255) as u8;
        }
    }
}

pub(crate) fn add8(plane: &mut [u8], stride: usize, x: usize, y: usize, r: &[i32; 64]) {
    for j in 0..8 {
        let row = &mut plane[(y + j) * stride + x..(y + j) * stride + x + 8];
        for i in 0..8 {
            row[i] = (row[i] as i32 + r[j * 8 + i]).clamp(0, 255) as u8;
        }
    }
}

fn put(
    plane: &mut [u8],
    stride: usize,
    x: usize,
    y: usize,
    w: usize,
    src: &[u8],
    sstride: usize,
    h: usize,
) {
    for j in 0..h {
        plane[(y + j) * stride + x..(y + j) * stride + x + w]
            .copy_from_slice(&src[j * sstride..j * sstride + w]);
    }
}

impl SliceDecoder<'_> {
    fn luma_block4(&self, blk: usize) -> [i32; 16] {
        let mut d = [0i32; 16];
        d.copy_from_slice(&self.coef.luma[blk * 16..blk * 16 + 16]);
        d
    }

    fn chroma_block4(&self, comp: usize, blk: usize) -> [i32; 16] {
        let mut d = [0i32; 16];
        d.copy_from_slice(&self.coef.chroma[comp][blk * 16..blk * 16 + 16]);
        d
    }

    pub(crate) fn recon_intra(
        &mut self,
        mt: Mt,
        i16_mode: u8,
        modes: &[u8; 16],
        chroma_mode: u8,
    ) -> Result<()> {
        let av_left = self.intra_nb(-1, 0);
        let av_top = self.intra_nb(0, -1);
        let av_tl = self.intra_nb(-1, -1);
        let av_tr = self.intra_nb(1, -1);
        let stride = self.frame.stride();
        let (x0, y0) = (self.mb_x * 16, self.mb_y * 16);
        match mt {
            Mt::I16(..) => {
                ensure!(
                    match i16_mode {
                        0 => av_top,
                        1 => av_left,
                        3 => av_top && av_left && av_tl,
                        _ => true,
                    },
                    "Intra16x16 prediction mode needs unavailable neighbours"
                );
                let mut top = [0u8; 16];
                let mut left = [0u8; 16];
                let mut tl = 0;
                if av_top {
                    top.copy_from_slice(
                        &self.frame.y[(y0 - 1) * stride + x0..(y0 - 1) * stride + x0 + 16],
                    );
                }
                if av_left {
                    for j in 0..16 {
                        left[j] = self.frame.y[(y0 + j) * stride + x0 - 1];
                    }
                }
                if av_tl {
                    tl = self.frame.y[(y0 - 1) * stride + x0 - 1];
                }
                let mut out = [0u8; 256];
                pred16x16(i16_mode, &top, &left, tl, av_top, av_left, &mut out);
                put(&mut self.frame.y, stride, x0, y0, 16, &out, 16, 16);
                for blk in 0..16 {
                    let d = self.luma_block4(blk);
                    if nonzero::<16>(&d) {
                        let r = idct4(&d);
                        let (bx, by) = BLK4_XY[blk];
                        add4(&mut self.frame.y, stride, x0 + bx * 4, y0 + by * 4, &r);
                    }
                }
            }
            Mt::INxN if !self.t8x8 => {
                for blk in 0..16 {
                    let (bx, by) = BLK4_XY[blk];
                    let (px, py) = (x0 + bx * 4, y0 + by * 4);
                    let has_top = by > 0 || av_top;
                    let has_left = bx > 0 || av_left;
                    let has_tl = match (bx > 0, by > 0) {
                        (true, true) => true,
                        (false, true) => av_left,
                        (true, false) => av_top,
                        (false, false) => av_tl,
                    };
                    let tr = if by == 0 {
                        if bx < 3 {
                            av_top
                        } else {
                            av_tr
                        }
                    } else if bx == 3 {
                        false
                    } else {
                        let (nx, ny) = (bx + 1, by - 1);
                        BLK4_XY
                            .iter()
                            .position(|&p| p == (nx, ny))
                            .is_some_and(|i| i < blk)
                    };
                    let mut e = Edge4 {
                        top: [0; 8],
                        left: [0; 4],
                        tl: 0,
                        has_top,
                        has_left,
                        has_tl,
                    };
                    if has_top {
                        e.top[..4].copy_from_slice(
                            &self.frame.y[(py - 1) * stride + px..(py - 1) * stride + px + 4],
                        );
                        if tr {
                            e.top[4..8].copy_from_slice(
                                &self.frame.y
                                    [(py - 1) * stride + px + 4..(py - 1) * stride + px + 8],
                            );
                        } else {
                            let v = e.top[3];
                            e.top[4..8].fill(v);
                        }
                    }
                    if has_left {
                        for j in 0..4 {
                            e.left[j] = self.frame.y[(py + j) * stride + px - 1];
                        }
                    }
                    if has_tl {
                        e.tl = self.frame.y[(py - 1) * stride + px - 1];
                    }
                    let mode = modes[blk];
                    ensure!(
                        rust_motion_h264enc::intra::mode_available(mode, has_top, has_left, has_tl),
                        "Intra4x4 prediction mode needs unavailable neighbours"
                    );
                    let mut out = [0u8; 16];
                    pred4x4(mode, &e, &mut out);
                    put(&mut self.frame.y, stride, px, py, 4, &out, 4, 4);
                    let d = self.luma_block4(blk);
                    if nonzero::<16>(&d) {
                        let r = idct4(&d);
                        add4(&mut self.frame.y, stride, px, py, &r);
                    }
                }
            }
            Mt::INxN => {
                for b8 in 0..4 {
                    let (bx, by) = (b8 & 1, b8 >> 1);
                    let (px, py) = (x0 + bx * 8, y0 + by * 8);
                    let has_top = by > 0 || av_top;
                    let has_left = bx > 0 || av_left;
                    let has_tl = match (bx > 0, by > 0) {
                        (true, true) => true,
                        (false, true) => av_left,
                        (true, false) => av_top,
                        (false, false) => av_tl,
                    };
                    let tr = match (bx, by) {
                        (0, 0) => av_top,
                        (1, 0) => av_tr,
                        (0, 1) => true,
                        _ => false,
                    };
                    let mut e = Edge8 {
                        top: [0; 16],
                        left: [0; 8],
                        tl: 0,
                        has_top,
                        has_left,
                        has_tl,
                    };
                    if has_top {
                        e.top[..8].copy_from_slice(
                            &self.frame.y[(py - 1) * stride + px..(py - 1) * stride + px + 8],
                        );
                        if tr {
                            e.top[8..16].copy_from_slice(
                                &self.frame.y
                                    [(py - 1) * stride + px + 8..(py - 1) * stride + px + 16],
                            );
                        } else {
                            let v = e.top[7];
                            e.top[8..16].fill(v);
                        }
                    }
                    if has_left {
                        for j in 0..8 {
                            e.left[j] = self.frame.y[(py + j) * stride + px - 1];
                        }
                    }
                    if has_tl {
                        e.tl = self.frame.y[(py - 1) * stride + px - 1];
                    }
                    let mode = modes[b8];
                    ensure!(
                        rust_motion_h264enc::intra::mode_available(mode, has_top, has_left, has_tl),
                        "Intra8x8 prediction mode needs unavailable neighbours"
                    );
                    let f = filter8(&e);
                    let mut out = [0u8; 64];
                    pred8x8(mode, &f, &mut out);
                    put(&mut self.frame.y, stride, px, py, 8, &out, 8, 8);
                    let mut d = [0i32; 64];
                    d.copy_from_slice(&self.coef.luma[b8 * 64..b8 * 64 + 64]);
                    if nonzero::<64>(&d) {
                        let r = idct8(&d);
                        add8(&mut self.frame.y, stride, px, py, &r);
                    }
                }
            }
            _ => {}
        }
        // chroma
        let cstride = self.frame.cstride();
        let (cx0, cy0) = (self.mb_x * 8, self.mb_y * 8);
        ensure!(
            match chroma_mode {
                1 => av_left,
                2 => av_top,
                3 => av_top && av_left && av_tl,
                _ => true,
            },
            "intra chroma prediction mode needs unavailable neighbours"
        );
        for comp in 0..2 {
            let mut top = [0u8; 8];
            let mut left = [0u8; 8];
            let mut tl = 0;
            {
                let plane = if comp == 0 {
                    &self.frame.u
                } else {
                    &self.frame.v
                };
                if av_top {
                    top.copy_from_slice(
                        &plane[(cy0 - 1) * cstride + cx0..(cy0 - 1) * cstride + cx0 + 8],
                    );
                }
                if av_left {
                    for j in 0..8 {
                        left[j] = plane[(cy0 + j) * cstride + cx0 - 1];
                    }
                }
                if av_tl {
                    tl = plane[(cy0 - 1) * cstride + cx0 - 1];
                }
            }
            let mut out = [0u8; 64];
            pred_chroma(chroma_mode, &top, &left, tl, av_top, av_left, &mut out);
            let plane = if comp == 0 {
                &mut self.frame.u
            } else {
                &mut self.frame.v
            };
            put(plane, cstride, cx0, cy0, 8, &out, 8, 8);
        }
        self.add_chroma_residual(self.pic.mbs[self.cur].cbp >> 4);
        Ok(())
    }

    fn add_chroma_residual(&mut self, chroma_cbp: u8) {
        if chroma_cbp == 0 {
            return;
        }
        let cstride = self.frame.cstride();
        let (cx0, cy0) = (self.mb_x * 8, self.mb_y * 8);
        for comp in 0..2 {
            for blk in 0..4 {
                let d = self.chroma_block4(comp, blk);
                if nonzero::<16>(&d) {
                    let r = idct4(&d);
                    let plane = if comp == 0 {
                        &mut self.frame.u
                    } else {
                        &mut self.frame.v
                    };
                    add4(
                        plane,
                        cstride,
                        cx0 + (blk & 1) * 4,
                        cy0 + (blk >> 1) * 4,
                        &r,
                    );
                }
            }
        }
    }

    /// Add the luma / chroma residual on top of the inter prediction already in the frame.
    pub(crate) fn recon_inter_residual(&mut self, cbp: u8) -> Result<()> {
        let stride = self.frame.stride();
        let (x0, y0) = (self.mb_x * 16, self.mb_y * 16);
        if cbp & 15 != 0 {
            if self.t8x8 {
                for b8 in 0..4 {
                    if (cbp >> b8) & 1 == 0 {
                        continue;
                    }
                    let mut d = [0i32; 64];
                    d.copy_from_slice(&self.coef.luma[b8 * 64..b8 * 64 + 64]);
                    if nonzero::<64>(&d) {
                        let r = idct8(&d);
                        add8(
                            &mut self.frame.y,
                            stride,
                            x0 + (b8 & 1) * 8,
                            y0 + (b8 >> 1) * 8,
                            &r,
                        );
                    }
                }
            } else {
                for blk in 0..16 {
                    if (cbp >> (blk / 4)) & 1 == 0 {
                        continue;
                    }
                    let d = self.luma_block4(blk);
                    if nonzero::<16>(&d) {
                        let r = idct4(&d);
                        let (bx, by) = BLK4_XY[blk];
                        add4(&mut self.frame.y, stride, x0 + bx * 4, y0 + by * 4, &r);
                    }
                }
            }
        }
        self.add_chroma_residual(cbp >> 4);
        Ok(())
    }
}
