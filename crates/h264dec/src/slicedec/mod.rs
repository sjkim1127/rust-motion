//! Slice data decoding: macroblock parsing (CAVLC and CABAC) and reconstruction.

mod intra_rec;
mod motion;
mod residual;

use crate::cabac::Cabac;
use crate::error::{ensure, invalid, unsupported, Result};
use crate::frame::{Frame, MbInfo, MbKind, PicState, RefPic};
use crate::params::{Pps, ScalingMatrices, Sps};
use crate::slice::{SliceHeader, SliceType};
use rust_motion_bitstream::BitReader;
use rust_motion_h264enc::tables::{
    chroma_qp, pos_class4, pos_class8, CODE_TO_CBP_INTER, CODE_TO_CBP_INTRA, DEQUANT4, DEQUANT8,
};

pub(crate) struct LevelScale {
    pub ls4: [[[i32; 16]; 6]; 6],
    pub ls8: [[[i32; 64]; 6]; 2],
}

impl LevelScale {
    pub fn new(m: &ScalingMatrices) -> Self {
        let mut ls4 = [[[0; 16]; 6]; 6];
        let mut ls8 = [[[0; 64]; 6]; 2];
        for l in 0..6 {
            for q in 0..6 {
                for p in 0..16 {
                    ls4[l][q][p] = m.w4[l][p] as i32 * DEQUANT4[q][pos_class4(p)];
                }
            }
        }
        for l in 0..2 {
            for q in 0..6 {
                for p in 0..64 {
                    ls8[l][q][p] = m.w8[l][p] as i32 * DEQUANT8[q][pos_class8(p)];
                }
            }
        }
        LevelScale { ls4, ls8 }
    }
}

/// Parsed macroblock type.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Mt {
    /// I_NxN (4x4 or 8x8 depending on transform_size_8x8_flag).
    INxN,
    /// Intra16x16: prediction mode, coded block pattern.
    I16(u8, u8),
    Pcm,
    /// P macroblock: 0 16x16, 1 16x8, 2 8x16, 3 8x8, 4 8x8ref0.
    P(u8),
    /// B macroblock type 0 (direct) ..= 22.
    B(u8),
}

/// Prediction shape of an inter macroblock.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Shape {
    S16x16,
    S16x8,
    S8x16,
    S8x8,
}

/// Inter macroblock description gathered while parsing.
#[derive(Clone, Copy)]
pub(crate) struct InterMb {
    pub shape: Shape,
    /// List usage per partition (bit0 = L0, bit1 = L1); 0 for direct sub-macroblocks.
    pub pred: [u8; 4],
    /// Sub-macroblock partition shape: 0 8x8, 1 8x4, 2 4x8, 3 4x4.
    pub sub_shape: [u8; 4],
    pub sub_direct: [bool; 4],
    pub direct16: bool,
}

pub(crate) struct SliceDecoder<'a> {
    pub sps: &'a Sps,
    pub pps: &'a Pps,
    pub hdr: &'a SliceHeader,
    pub pic: &'a mut PicState,
    pub frame: &'a mut Frame,
    pub refs: &'a [Vec<RefPic>; 2],
    pub cur_poc: i32,
    pub ls: LevelScale,
    pub slice_idx: i32,
    pub mb_w: usize,
    pub mb_h: usize,
    pub br: BitReader<'a>,
    pub cabac: Option<Cabac<'a>>,
    pub qp: i32,
    pub last_dqp_nz: bool,
    pub cur: usize,
    pub mb_x: usize,
    pub mb_y: usize,
    /// Implicit bi-prediction weights `[ref0][ref1] = (w0, w1)`.
    pub implicit: Vec<Vec<(i32, i32)>>,
    // Current macroblock working state.
    pub coef: Box<residual::Coefs>,
    pub t8x8: bool,
}

impl<'a> SliceDecoder<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sps: &'a Sps,
        pps: &'a Pps,
        hdr: &'a SliceHeader,
        rbsp: &'a [u8],
        pic: &'a mut PicState,
        frame: &'a mut Frame,
        refs: &'a [Vec<RefPic>; 2],
        cur_poc: i32,
        slice_idx: i32,
    ) -> Result<Self> {
        let mut br = BitReader::new(rbsp);
        br.seek_bits(hdr.data_bit_pos);
        let mut cabac = None;
        if pps.cabac {
            br.byte_align();
            let mut c = Cabac::new(rbsp, br.byte_pos());
            c.init_contexts(
                hdr.slice_type == SliceType::I,
                hdr.cabac_init_idc,
                hdr.slice_qp,
            )?;
            c.start();
            cabac = Some(c);
        }
        let ls = LevelScale::new(&pps.matrices(sps));
        let mut d = SliceDecoder {
            sps,
            pps,
            hdr,
            mb_w: sps.mb_width as usize,
            mb_h: sps.mb_height as usize,
            pic,
            frame,
            refs,
            cur_poc,
            ls,
            slice_idx,
            br,
            cabac,
            qp: hdr.slice_qp,
            last_dqp_nz: false,
            cur: 0,
            mb_x: 0,
            mb_y: 0,
            implicit: Vec::new(),
            coef: Box::new(residual::Coefs::new()),
            t8x8: false,
        };
        if hdr.slice_type == SliceType::B && pps.weighted_bipred_idc == 2 {
            d.compute_implicit_weights();
        }
        Ok(d)
    }

    #[inline]
    pub fn is_b(&self) -> bool {
        self.hdr.slice_type == SliceType::B
    }

    #[inline]
    pub fn is_i(&self) -> bool {
        self.hdr.slice_type == SliceType::I
    }

    /// Macroblock at offset `(dx, dy)` if it is available (same slice, already decoded).
    #[inline]
    pub fn nb_mb(&self, dx: i32, dy: i32) -> Option<usize> {
        let x = self.mb_x as i32 + dx;
        let y = self.mb_y as i32 + dy;
        if x < 0 || y < 0 || x >= self.mb_w as i32 || y >= self.mb_h as i32 {
            return None;
        }
        let i = y as usize * self.mb_w + x as usize;
        if self.pic.mbs[i].slice == self.slice_idx {
            Some(i)
        } else {
            None
        }
    }

    /// Whether a neighbouring macroblock may be used for intra prediction.
    pub fn intra_nb(&self, dx: i32, dy: i32) -> bool {
        match self.nb_mb(dx, dy) {
            None => false,
            Some(i) => !self.pps.constrained_intra_pred || self.pic.mbs[i].intra(),
        }
    }

    /// Decode all macroblocks of the slice.
    pub fn decode(&mut self) -> Result<()> {
        let total = self.mb_w * self.mb_h;
        let mut addr = self.hdr.first_mb as usize;
        ensure!(addr < total, "first_mb_in_slice out of range");
        let cabac = self.cabac.is_some();
        loop {
            if cabac {
                if self.cabac.as_ref().is_some_and(|c| c.overrun()) {
                    return invalid("CABAC slice data overrun");
                }
            } else if !self.is_i() {
                let run = self.br.read_ue()? as usize;
                ensure!(
                    addr.checked_add(run).is_some_and(|end| end <= total),
                    "mb_skip_run past the end of the picture"
                );
                for _ in 0..run {
                    self.start_mb(addr);
                    self.decode_skip_mb()?;
                    addr += 1;
                }
                if run > 0 && !self.br.more_rbsp_data() {
                    return Ok(());
                }
                ensure!(addr < total, "slice data past the end of the picture");
            }
            self.start_mb(addr);
            if cabac && !self.is_i() {
                let skip = self.cabac_skip_flag();
                if skip {
                    self.decode_skip_mb()?;
                    if self.cabac_end_of_slice() {
                        return Ok(());
                    }
                    addr += 1;
                    ensure!(addr < total, "slice data past the end of the picture");
                    continue;
                }
            }
            self.decode_mb()?;
            let end = if cabac {
                self.cabac_end_of_slice()
            } else {
                !self.br.more_rbsp_data()
            };
            if end {
                return Ok(());
            }
            addr += 1;
            ensure!(addr < total, "slice data past the end of the picture");
        }
    }

    fn cabac_end_of_slice(&mut self) -> bool {
        match self.cabac.as_mut() {
            Some(c) => c.terminate() == 1,
            None => true,
        }
    }

    /// Reset per-macroblock state and claim the macroblock for this slice.
    fn start_mb(&mut self, addr: usize) {
        self.cur = addr;
        self.mb_x = addr % self.mb_w;
        self.mb_y = addr / self.mb_w;
        let c = addr;
        let mut info = MbInfo::EMPTY;
        info.slice = self.slice_idx;
        info.qp = self.qp as i8;
        self.pic.mbs[c] = info;
        self.pic.nz[c] = [0; 24];
        self.pic.ipred[c] = [2; 16];
        self.pic.mvd[c] = [[[0; 2]; 16]; 2];
        self.pic.ref_ctx[c] = [[0; 4]; 2];
        let m = &mut self.frame.motion;
        for b in 0..16 {
            m.mv[c * 16 + b] = [[0; 2]; 2];
        }
        m.ref_idx[c] = [[-1; 4]; 2];
        m.ref_pic[c] = [[-1; 4]; 2];
        m.intra[c] = false;
        self.pic.decoded_mbs += 1;
        self.t8x8 = false;
    }

    fn decode_skip_mb(&mut self) -> Result<()> {
        let c = self.cur;
        self.pic.mbs[c].skip = true;
        self.pic.mbs[c].kind = MbKind::Inter;
        self.pic.mbs[c].qp = self.qp as i8;
        self.last_dqp_nz = false;
        if self.is_b() {
            self.pic.mbs[c].direct = true;
            self.derive_direct_mb()?;
            self.mc_direct_mb();
        } else {
            self.derive_p_skip()?;
            self.mc_partition(0, 0, 4, 4);
        }
        Ok(())
    }

    // ------------------------------------------------------------------ macroblock layer

    fn decode_mb(&mut self) -> Result<()> {
        let mt = if self.cabac.is_some() {
            self.cabac_mb_type()?
        } else {
            self.cavlc_mb_type()?
        };
        match mt {
            Mt::Pcm => self.decode_pcm(),
            Mt::INxN | Mt::I16(..) => self.decode_intra_mb(mt),
            Mt::P(_) | Mt::B(_) => self.decode_inter_mb(mt),
        }
    }

    fn cavlc_mb_type(&mut self) -> Result<Mt> {
        let v = self.br.read_ue()?;
        let intra = |u: u32| -> Result<Mt> {
            match u {
                0 => Ok(Mt::INxN),
                1..=24 => Ok(Mt::I16(
                    ((u - 1) % 4) as u8,
                    ((((u - 1) / 4) % 3) as u8) << 4 | if u >= 13 { 15 } else { 0 },
                )),
                25 => Ok(Mt::Pcm),
                _ => invalid("mb_type out of range"),
            }
        };
        match self.hdr.slice_type {
            SliceType::I => intra(v),
            SliceType::P => {
                if v < 5 {
                    Ok(Mt::P(v as u8))
                } else {
                    intra(v - 5)
                }
            }
            SliceType::B => {
                if v < 23 {
                    Ok(Mt::B(v as u8))
                } else {
                    intra(v - 23)
                }
            }
        }
    }

    fn cabac_mb_type(&mut self) -> Result<Mt> {
        let (lc, tc) = (self.nb_mb(-1, 0), self.nb_mb(0, -1));
        match self.hdr.slice_type {
            SliceType::I => {
                let cond = |m: Option<usize>, s: &Self| {
                    m.is_some_and(|i| {
                        s.pic.mbs[i].kind != MbKind::I4x4 && s.pic.mbs[i].kind != MbKind::I8x8
                    }) as usize
                };
                let inc = cond(lc, self) + cond(tc, self);
                self.cabac_intra_type(3, 3 + inc, true)
            }
            SliceType::P => {
                let c = self
                    .cabac
                    .as_mut()
                    .ok_or_else(|| crate::error::Error::Invalid("cabac".into()))?;
                if c.decision(14) == 1 {
                    return self.cabac_intra_type(17, 17, false);
                }
                let b1 = c.decision(15);
                if b1 == 0 {
                    let b2 = c.decision(16);
                    Ok(Mt::P(if b2 == 0 { 0 } else { 3 }))
                } else {
                    let b2 = c.decision(17);
                    Ok(Mt::P(if b2 == 1 { 1 } else { 2 }))
                }
            }
            SliceType::B => {
                let cond =
                    |m: Option<usize>, s: &Self| m.is_some_and(|i| !s.pic.mbs[i].direct) as usize;
                let inc = cond(lc, self) + cond(tc, self);
                let c = self
                    .cabac
                    .as_mut()
                    .ok_or_else(|| crate::error::Error::Invalid("cabac".into()))?;
                if c.decision(27 + inc) == 0 {
                    return Ok(Mt::B(0));
                }
                if c.decision(27 + 3) == 0 {
                    return Ok(Mt::B(1 + c.decision(27 + 5) as u8));
                }
                let mut bits = c.decision(27 + 4) << 3;
                bits |= c.decision(27 + 5) << 2;
                bits |= c.decision(27 + 5) << 1;
                bits |= c.decision(27 + 5);
                match bits {
                    0..=7 => Ok(Mt::B(bits as u8 + 3)),
                    13 => self.cabac_intra_type(32, 32, false),
                    14 => Ok(Mt::B(11)),
                    15 => Ok(Mt::B(22)),
                    _ => {
                        let b = (bits << 1) | c.decision(27 + 5);
                        Ok(Mt::B((b - 4) as u8))
                    }
                }
            }
        }
    }

    /// Intra mb_type bins (9.3.2.5). `off` = ctxIdxOffset of the table; `b0ctx` = context of bin 0.
    fn cabac_intra_type(&mut self, off: usize, b0ctx: usize, i_slice: bool) -> Result<Mt> {
        let c = self
            .cabac
            .as_mut()
            .ok_or_else(|| crate::error::Error::Invalid("cabac".into()))?;
        if c.decision(b0ctx) == 0 {
            return Ok(Mt::INxN);
        }
        if c.terminate() == 1 {
            return Ok(Mt::Pcm);
        }
        let (luma, chroma, pred);
        if i_slice {
            luma = c.decision(off + 3);
            let cn = c.decision(off + 4);
            chroma = if cn == 0 { 0 } else { 1 + c.decision(off + 5) };
            let hi = c.decision(off + 6);
            let lo = c.decision(off + 7);
            pred = hi << 1 | lo;
        } else {
            luma = c.decision(off + 1);
            let cn = c.decision(off + 2);
            chroma = if cn == 0 { 0 } else { 1 + c.decision(off + 2) };
            let hi = c.decision(off + 3);
            let lo = c.decision(off + 3);
            pred = hi << 1 | lo;
        }
        Ok(Mt::I16(
            pred as u8,
            (chroma as u8) << 4 | if luma == 1 { 15 } else { 0 },
        ))
    }

    fn cabac_skip_flag(&mut self) -> bool {
        let base = if self.is_b() { 24 } else { 11 };
        let cond = |m: Option<usize>, s: &Self| m.is_some_and(|i| !s.pic.mbs[i].skip) as usize;
        let inc = cond(self.nb_mb(-1, 0), self) + cond(self.nb_mb(0, -1), self);
        self.cabac
            .as_mut()
            .is_some_and(|c| c.decision(base + inc) == 1)
    }

    fn decode_pcm(&mut self) -> Result<()> {
        let c = self.cur;
        let (data, start): (&[u8], usize) = if let Some(cb) = self.cabac.as_ref() {
            (cb.data(), cb.bit_pos().div_ceil(8))
        } else {
            self.br.byte_align();
            (self.br.data(), self.br.byte_pos())
        };
        ensure!(start + 384 <= data.len(), "truncated I_PCM samples");
        let stride = self.frame.stride();
        let cstride = self.frame.cstride();
        let (x0, y0) = (self.mb_x * 16, self.mb_y * 16);
        for j in 0..16 {
            let o = (y0 + j) * stride + x0;
            self.frame.y[o..o + 16].copy_from_slice(&data[start + j * 16..start + j * 16 + 16]);
        }
        for comp in 0..2 {
            let base = start + 256 + comp * 64;
            for j in 0..8 {
                let o = (self.mb_y * 8 + j) * cstride + self.mb_x * 8;
                let src = &data[base + j * 8..base + j * 8 + 8];
                if comp == 0 {
                    self.frame.u[o..o + 8].copy_from_slice(src);
                } else {
                    self.frame.v[o..o + 8].copy_from_slice(src);
                }
            }
        }
        let end = start + 384;
        if let Some(cb) = self.cabac.as_mut() {
            cb.restart_at(end);
        } else {
            self.br.seek_bits(end * 8);
        }
        let m = &mut self.pic.mbs[c];
        m.kind = MbKind::Pcm;
        m.qp = 0;
        m.cbp = 0x2f;
        m.dc_cbf = 7;
        m.nzmask = 0xffff;
        self.pic.nz[c] = [16; 24];
        self.frame.motion.intra[c] = true;
        self.last_dqp_nz = false;
        Ok(())
    }

    fn read_qp_delta(&mut self) -> Result<()> {
        let delta = if let Some(cb) = self.cabac.as_mut() {
            let mut k = 0u32;
            if cb.decision(60 + self.last_dqp_nz as usize) == 1 {
                k = 1;
                while cb.decision(if k == 1 { 62 } else { 63 }) == 1 {
                    k += 1;
                    if k > 200 {
                        return invalid("mb_qp_delta too long");
                    }
                }
            }
            if k & 1 == 1 {
                k.div_ceil(2) as i32
            } else {
                -((k / 2) as i32)
            }
        } else {
            self.br.read_se()?
        };
        ensure!((-26..=25).contains(&delta), "mb_qp_delta out of range");
        self.last_dqp_nz = delta != 0;
        self.qp = (self.qp + delta + 52) % 52;
        self.pic.mbs[self.cur].qp = self.qp as i8;
        Ok(())
    }

    fn read_cbp(&mut self, intra: bool) -> Result<u8> {
        if self.cabac.is_some() {
            return Ok(self.cabac_cbp());
        }
        let code = self.br.read_ue()?;
        ensure!(code < 48, "coded_block_pattern out of range");
        Ok(if intra {
            CODE_TO_CBP_INTRA[code as usize]
        } else {
            CODE_TO_CBP_INTER[code as usize]
        })
    }

    fn cabac_cbp(&mut self) -> u8 {
        let left = self.nb_mb(-1, 0).map(|i| self.pic.mbs[i].cbp);
        let top = self.nb_mb(0, -1).map(|i| self.pic.mbs[i].cbp);
        let Some(c) = self.cabac.as_mut() else {
            return 0;
        };
        let mut cbp = 0u8;
        for b8 in 0..4usize {
            let bit = |m: Option<u8>, idx: usize| m.is_some_and(|v| (v >> idx) & 1 == 0) as usize;
            let cur = |idx: usize| ((cbp >> idx) & 1 == 0) as usize;
            let (ca, cb) = match b8 {
                0 => (bit(left, 1), bit(top, 2)),
                1 => (cur(0), bit(top, 3)),
                2 => (bit(left, 3), cur(0)),
                _ => (cur(2), cur(1)),
            };
            if c.decision(73 + ca + 2 * cb) == 1 {
                cbp |= 1 << b8;
            }
        }
        let cc = |m: Option<u8>, two: bool| {
            m.is_some_and(|v| if two { v >> 4 == 2 } else { v >> 4 != 0 }) as usize
        };
        if c.decision(77 + cc(left, false) + 2 * cc(top, false)) == 1 {
            let two = c.decision(77 + 4 + cc(left, true) + 2 * cc(top, true));
            cbp |= (1 + two as u8) << 4;
        }
        cbp
    }

    fn read_t8x8_flag(&mut self) -> bool {
        if self.cabac.is_some() {
            let cond = |m: Option<usize>, s: &Self| m.is_some_and(|i| s.pic.mbs[i].t8x8) as usize;
            let inc = cond(self.nb_mb(-1, 0), self) + cond(self.nb_mb(0, -1), self);
            self.cabac
                .as_mut()
                .is_some_and(|c| c.decision(399 + inc) == 1)
        } else {
            self.br.read_bit().unwrap_or(false)
        }
    }

    fn read_chroma_mode(&mut self) -> Result<u8> {
        if let Some(_c) = self.cabac.as_ref() {
            let cond = |m: Option<usize>, s: &Self| {
                m.is_some_and(|i| s.pic.mbs[i].chroma_mode != 0) as usize
            };
            let inc = cond(self.nb_mb(-1, 0), self) + cond(self.nb_mb(0, -1), self);
            let c = self
                .cabac
                .as_mut()
                .ok_or_else(|| crate::error::Error::Invalid("cabac".into()))?;
            if c.decision(64 + inc) == 0 {
                return Ok(0);
            }
            if c.decision(67) == 0 {
                return Ok(1);
            }
            return Ok(2 + c.decision(67) as u8);
        }
        let v = self.br.read_ue()?;
        ensure!(v <= 3, "intra_chroma_pred_mode out of range");
        Ok(v as u8)
    }

    /// Neighbour intra 4x4 prediction mode at absolute 4x4 coordinates; `None` when it forces DC.
    fn ipm_nb(&self, ax: i32, ay: i32) -> Option<i8> {
        if ax < 0 || ay < 0 || ax >= self.mb_w as i32 * 4 || ay >= self.mb_h as i32 * 4 {
            return None;
        }
        let mb = (ay as usize / 4) * self.mb_w + ax as usize / 4;
        if self.pic.mbs[mb].slice != self.slice_idx {
            return None;
        }
        match self.pic.mbs[mb].kind {
            MbKind::Inter => {
                if self.pps.constrained_intra_pred {
                    None
                } else {
                    Some(2)
                }
            }
            MbKind::I4x4 | MbKind::I8x8 => {
                Some(self.pic.ipred[mb][(ay as usize % 4) * 4 + ax as usize % 4])
            }
            _ => Some(2),
        }
    }

    fn decode_intra_mb(&mut self, mt: Mt) -> Result<()> {
        let c = self.cur;
        self.frame.motion.intra[c] = true;
        let mut cbp;
        let mut i16_mode = 0;
        let mut intra_modes = [0u8; 16];
        match mt {
            Mt::INxN => {
                self.t8x8 = self.pps.transform_8x8_mode && self.read_t8x8_flag();
                self.pic.mbs[c].kind = if self.t8x8 {
                    MbKind::I8x8
                } else {
                    MbKind::I4x4
                };
                self.pic.mbs[c].t8x8 = self.t8x8;
                cbp = 0;
                self.read_intra_modes(&mut intra_modes)?;
            }
            Mt::I16(m, cb) => {
                self.pic.mbs[c].kind = MbKind::I16x16;
                i16_mode = m;
                cbp = cb;
            }
            _ => return invalid("not an intra macroblock"),
        }
        let chroma_mode = self.read_chroma_mode()?;
        self.pic.mbs[c].chroma_mode = chroma_mode;
        if !matches!(mt, Mt::I16(..)) {
            cbp = self.read_cbp(true)?;
        }
        self.pic.mbs[c].cbp = cbp;
        if cbp != 0 || matches!(mt, Mt::I16(..)) {
            self.read_qp_delta()?;
            self.parse_residual(cbp, true, matches!(mt, Mt::I16(..)))?;
        } else {
            self.last_dqp_nz = false;
            self.coef.clear();
        }
        self.finish_nzmask();
        self.recon_intra(mt, i16_mode, &intra_modes, chroma_mode)
    }

    /// Parse prev_intra*_pred_mode_flag / rem_intra*_pred_mode and derive the actual modes.
    /// `modes[blk]` is indexed by decoding block index (4x4: 0..16, 8x8: 0..4).
    fn read_intra_modes(&mut self, modes: &mut [u8; 16]) -> Result<()> {
        let n = if self.t8x8 { 4 } else { 16 };
        for blk in 0..n {
            let (prev, rem) = if let Some(c) = self.cabac.as_mut() {
                if c.decision(68) == 1 {
                    (true, 0)
                } else {
                    let r = c.decision(69) | c.decision(69) << 1 | c.decision(69) << 2;
                    (false, r)
                }
            } else if self.br.read_bit()? {
                (true, 0)
            } else {
                (false, self.br.read_bits(3)?)
            };
            let (bx, by) = if self.t8x8 {
                ((blk & 1) * 2, (blk >> 1) * 2)
            } else {
                let (x, y) = rust_motion_h264enc::tables::BLK4_XY[blk];
                (x, y)
            };
            let ax = (self.mb_x * 4 + bx) as i32;
            let ay = (self.mb_y * 4 + by) as i32;
            let pred = match (self.ipm_nb(ax - 1, ay), self.ipm_nb(ax, ay - 1)) {
                (Some(a), Some(b)) => a.min(b) as u32,
                _ => 2,
            };
            let mode = if prev {
                pred
            } else if rem < pred {
                rem
            } else {
                rem + 1
            };
            modes[blk] = mode as u8;
            let ip = &mut self.pic.ipred[self.cur];
            if self.t8x8 {
                for dy in 0..2 {
                    for dx in 0..2 {
                        ip[(by + dy) * 4 + bx + dx] = mode as i8;
                    }
                }
            } else {
                ip[by * 4 + bx] = mode as i8;
            }
        }
        Ok(())
    }

    /// Combine per-block coefficient flags into the deblocking mask.
    fn finish_nzmask(&mut self) {
        let c = self.cur;
        let nz = &self.pic.nz[c];
        let mut mask = 0u16;
        for b in 0..16 {
            if nz[b] != 0 {
                mask |= 1 << b;
            }
        }
        if self.pic.mbs[c].t8x8 {
            for q in 0..4usize {
                let base = (q >> 1) * 8 + (q & 1) * 2;
                let m8 = (1u16 << base) | (1 << (base + 1)) | (1 << (base + 4)) | (1 << (base + 5));
                if mask & m8 != 0 {
                    mask |= m8;
                }
            }
        }
        self.pic.mbs[c].nzmask = mask;
    }

    // ------------------------------------------------------------------ inter macroblocks

    fn decode_inter_mb(&mut self, mt: Mt) -> Result<()> {
        let c = self.cur;
        self.pic.mbs[c].kind = MbKind::Inter;
        let mut im = InterMb {
            shape: Shape::S16x16,
            pred: [0; 4],
            sub_shape: [0; 4],
            sub_direct: [false; 4],
            direct16: false,
        };
        let mut ref0 = false;
        match mt {
            Mt::P(t) => {
                im.shape = match t {
                    0 => Shape::S16x16,
                    1 => Shape::S16x8,
                    2 => Shape::S8x16,
                    _ => Shape::S8x8,
                };
                ref0 = t == 4;
                im.pred = [1; 4];
            }
            Mt::B(t) => self.b_type_info(t, &mut im),
            _ => return invalid("not an inter macroblock"),
        }
        if im.direct16 {
            self.pic.mbs[c].direct = true;
        }
        if im.shape == Shape::S8x8 {
            self.read_sub_mb_types(&mut im)?;
        }
        let n_parts = match im.shape {
            Shape::S16x16 => 1,
            Shape::S16x8 | Shape::S8x16 => 2,
            Shape::S8x8 => 4,
        };
        // Direct prediction first (it does not depend on neighbours inside the macroblock).
        if im.direct16 {
            self.derive_direct_mb()?;
        } else if im.shape == Shape::S8x8 && im.sub_direct.iter().any(|&d| d) {
            self.derive_direct_sub(&im.sub_direct)?;
        }
        if !im.direct16 {
            // reference indices
            for list in 0..2 {
                for p in 0..n_parts {
                    if im.pred[p] & (1 << list) == 0 {
                        continue;
                    }
                    let (x8, y8, w8, h8) = part_rect8(im.shape, p);
                    let n = self.hdr.num_ref_idx[list] as i32;
                    let r = if n > 1 && !ref0 {
                        self.read_ref_idx(list, x8, y8, n)?
                    } else {
                        0
                    };
                    ensure!(
                        (r as usize) < self.refs[list].len(),
                        "ref_idx {r} beyond the reference list"
                    );
                    self.set_ref(list, x8, y8, w8, h8, r);
                    if r > 0 {
                        for yy in y8..y8 + h8 {
                            for xx in x8..x8 + w8 {
                                self.pic.ref_ctx[c][list][yy * 2 + xx] = 1;
                            }
                        }
                    }
                }
            }
            // motion vectors
            for list in 0..2 {
                let mut done: u16 = 0;
                for p in 0..n_parts {
                    let subs = self.sub_parts(&im, p);
                    for &(x4, y4, w4, h4) in subs.iter() {
                        if im.pred[p] & (1 << list) != 0 {
                            let r =
                                self.frame.motion.ref_idx[c][list][(y4 / 2) * 2 + x4 / 2] as i32;
                            let dir = match (im.shape, p) {
                                (Shape::S16x8, 0) => motion::Dir::Top,
                                (Shape::S16x8, 1) => motion::Dir::Bottom,
                                (Shape::S8x16, 0) => motion::Dir::Left,
                                (Shape::S8x16, 1) => motion::Dir::Right,
                                _ => motion::Dir::None,
                            };
                            let mvp = self.pred_mv(
                                list, x4 as i32, y4 as i32, w4 as i32, h4 as i32, r, dir, done,
                            );
                            let (dx, dy) = self.read_mvd(list, x4, y4)?;
                            let mv = [
                                (mvp[0] as i32 + dx).clamp(-32768, 32767) as i16,
                                (mvp[1] as i32 + dy).clamp(-32768, 32767) as i16,
                            ];
                            self.set_mv(list, x4, y4, w4, h4, mv);
                            self.set_mvd(list, x4, y4, w4, h4, dx, dy);
                        }
                        done |= block_mask(x4, y4, w4, h4);
                    }
                }
            }
        }
        // cbp, transform size, qp delta
        let cbp = self.read_cbp(false)?;
        self.pic.mbs[c].cbp = cbp;
        if cbp & 15 != 0 && self.pps.transform_8x8_mode {
            let mut ok = true;
            if im.direct16 {
                ok = self.sps.direct_8x8_inference;
            } else if im.shape == Shape::S8x8 {
                for k in 0..4 {
                    if im.sub_direct[k] {
                        ok &= self.sps.direct_8x8_inference;
                    } else {
                        ok &= im.sub_shape[k] == 0;
                    }
                }
            }
            if ok {
                self.t8x8 = self.read_t8x8_flag();
                self.pic.mbs[c].t8x8 = self.t8x8;
            }
        }
        if cbp != 0 {
            self.read_qp_delta()?;
            self.parse_residual(cbp, false, false)?;
        } else {
            self.last_dqp_nz = false;
            self.coef.clear();
        }
        self.finish_nzmask();
        // prediction + residual
        if im.direct16 {
            self.mc_direct_mb();
        } else {
            for p in 0..n_parts {
                if im.shape == Shape::S8x8 && im.sub_direct[p] {
                    self.mc_direct_quadrant(p);
                    continue;
                }
                let subs = self.sub_parts(&im, p);
                for &(x4, y4, w4, h4) in subs.iter() {
                    self.mc_partition(x4, y4, w4, h4);
                }
            }
        }
        self.recon_inter_residual(cbp)
    }

    /// Partition list (4x4 units) of macroblock partition / sub-macroblock `p`.
    fn sub_parts(&self, im: &InterMb, p: usize) -> Vec<(usize, usize, usize, usize)> {
        match im.shape {
            Shape::S16x16 => vec![(0, 0, 4, 4)],
            Shape::S16x8 => vec![(0, p * 2, 4, 2)],
            Shape::S8x16 => vec![(p * 2, 0, 2, 4)],
            Shape::S8x8 => {
                let (qx, qy) = ((p & 1) * 2, (p >> 1) * 2);
                if im.sub_direct[p] {
                    return vec![(qx, qy, 2, 2)];
                }
                match im.sub_shape[p] {
                    0 => vec![(qx, qy, 2, 2)],
                    1 => vec![(qx, qy, 2, 1), (qx, qy + 1, 2, 1)],
                    2 => vec![(qx, qy, 1, 2), (qx + 1, qy, 1, 2)],
                    _ => vec![
                        (qx, qy, 1, 1),
                        (qx + 1, qy, 1, 1),
                        (qx, qy + 1, 1, 1),
                        (qx + 1, qy + 1, 1, 1),
                    ],
                }
            }
        }
    }

    fn b_type_info(&self, t: u8, im: &mut InterMb) {
        const PAIRS: [(u8, u8); 9] = [
            (1, 1),
            (2, 2),
            (1, 2),
            (2, 1),
            (1, 3),
            (2, 3),
            (3, 1),
            (3, 2),
            (3, 3),
        ];
        match t {
            0 => {
                im.direct16 = true;
                im.shape = Shape::S16x16;
            }
            1..=3 => {
                im.shape = Shape::S16x16;
                im.pred = [t; 4];
            }
            4..=21 => {
                let (a, b) = PAIRS[((t - 4) / 2) as usize];
                im.shape = if t.is_multiple_of(2) {
                    Shape::S16x8
                } else {
                    Shape::S8x16
                };
                im.pred = [a, b, 0, 0];
            }
            _ => im.shape = Shape::S8x8,
        }
    }

    fn read_sub_mb_types(&mut self, im: &mut InterMb) -> Result<()> {
        for k in 0..4 {
            if self.is_b() {
                let t = if let Some(c) = self.cabac.as_mut() {
                    cabac_sub_b(c)
                } else {
                    self.br.read_ue()?
                };
                ensure!(t <= 12, "sub_mb_type out of range");
                // (list usage, shape)
                const SUB: [(u8, u8); 13] = [
                    (0, 0),
                    (1, 0),
                    (2, 0),
                    (3, 0),
                    (1, 1),
                    (1, 2),
                    (2, 1),
                    (2, 2),
                    (3, 1),
                    (3, 2),
                    (1, 3),
                    (2, 3),
                    (3, 3),
                ];
                im.pred[k] = SUB[t as usize].0;
                im.sub_shape[k] = SUB[t as usize].1;
                im.sub_direct[k] = t == 0;
            } else {
                let t = if let Some(c) = self.cabac.as_mut() {
                    if c.decision(21) == 1 {
                        0
                    } else if c.decision(22) == 0 {
                        1
                    } else if c.decision(23) == 1 {
                        2
                    } else {
                        3
                    }
                } else {
                    self.br.read_ue()?
                };
                ensure!(t <= 3, "sub_mb_type out of range");
                im.pred[k] = 1;
                im.sub_shape[k] = t as u8;
            }
        }
        Ok(())
    }

    fn read_ref_idx(&mut self, list: usize, x8: usize, y8: usize, n: i32) -> Result<i32> {
        if self.cabac.is_some() {
            let c = self.cur;
            let rc = |s: &Self, dx: i32, dy: i32| -> usize {
                // neighbour 8x8 block of (x8, y8)
                let (nx, ny) = (x8 as i32 + dx, y8 as i32 + dy);
                if nx >= 0 && ny >= 0 {
                    return s.pic.ref_ctx[c][list][ny as usize * 2 + nx as usize] as usize;
                }
                match s.nb_mb(if nx < 0 { -1 } else { 0 }, if ny < 0 { -1 } else { 0 }) {
                    None => 0,
                    Some(m) => {
                        let (px, py) = (
                            if nx < 0 { 1 } else { nx as usize },
                            if ny < 0 { 1 } else { ny as usize },
                        );
                        s.pic.ref_ctx[m][list][py * 2 + px] as usize
                    }
                }
            };
            let inc = rc(self, -1, 0) + 2 * rc(self, 0, -1);
            let cb = self
                .cabac
                .as_mut()
                .ok_or_else(|| crate::error::Error::Invalid("cabac".into()))?;
            let mut v = 0;
            if cb.decision(54 + inc) == 1 {
                v = 1;
                let mut ctx = 54 + 4;
                while cb.decision(ctx) == 1 {
                    v += 1;
                    ctx = 54 + 5;
                    if v > 32 {
                        return invalid("ref_idx too large");
                    }
                }
            }
            ensure!(v < n, "ref_idx out of range");
            return Ok(v);
        }
        let v = if n == 2 {
            1 - self.br.read_bit()? as i32
        } else {
            self.br.read_ue()? as i32
        };
        ensure!(v < n, "ref_idx out of range");
        Ok(v)
    }

    fn read_mvd(&mut self, list: usize, x4: usize, y4: usize) -> Result<(i32, i32)> {
        if self.cabac.is_some() {
            let c = self.cur;
            let sum = |s: &Self, comp: usize| -> u32 {
                let a = if x4 > 0 {
                    s.pic.mvd[c][list][y4 * 4 + x4 - 1][comp] as u32
                } else {
                    s.nb_mb(-1, 0)
                        .map_or(0, |m| s.pic.mvd[m][list][y4 * 4 + 3][comp] as u32)
                };
                let b = if y4 > 0 {
                    s.pic.mvd[c][list][(y4 - 1) * 4 + x4][comp] as u32
                } else {
                    s.nb_mb(0, -1)
                        .map_or(0, |m| s.pic.mvd[m][list][12 + x4][comp] as u32)
                };
                a + b
            };
            let (sx, sy) = (sum(self, 0), sum(self, 1));
            let cb = self
                .cabac
                .as_mut()
                .ok_or_else(|| crate::error::Error::Invalid("cabac".into()))?;
            let dx = cb.mvd(40, sx)?;
            let dy = cb.mvd(47, sy)?;
            return Ok((dx, dy));
        }
        let dx = self.br.read_se()?;
        let dy = self.br.read_se()?;
        ensure!(
            dx.unsigned_abs() <= 1 << 15 && dy.unsigned_abs() <= 1 << 15,
            "mvd out of range"
        );
        Ok((dx, dy))
    }

    fn set_mvd(
        &mut self,
        list: usize,
        x4: usize,
        y4: usize,
        w4: usize,
        h4: usize,
        dx: i32,
        dy: i32,
    ) {
        let c = self.cur;
        let (ax, ay) = (
            dx.unsigned_abs().min(255) as u8,
            dy.unsigned_abs().min(255) as u8,
        );
        for y in y4..y4 + h4 {
            for x in x4..x4 + w4 {
                self.pic.mvd[c][list][y * 4 + x] = [ax, ay];
            }
        }
    }
}

fn cabac_sub_b(c: &mut Cabac) -> u32 {
    if c.decision(36) == 0 {
        return 0;
    }
    if c.decision(37) == 0 {
        return 1 + c.decision(39);
    }
    let mut t = 3;
    if c.decision(38) == 1 {
        if c.decision(39) == 1 {
            return 11 + c.decision(39);
        }
        t += 4;
    }
    t += 2 * c.decision(39);
    t += c.decision(39);
    t
}

/// 8x8 block rectangle (x8, y8, w8, h8) of macroblock partition `p` (sub-macroblocks for 8x8).
pub(crate) fn part_rect8(shape: Shape, p: usize) -> (usize, usize, usize, usize) {
    match shape {
        Shape::S16x16 => (0, 0, 2, 2),
        Shape::S16x8 => (0, p, 2, 1),
        Shape::S8x16 => (p, 0, 1, 2),
        Shape::S8x8 => (p & 1, p >> 1, 1, 1),
    }
}

pub(crate) fn block_mask(x4: usize, y4: usize, w4: usize, h4: usize) -> u16 {
    let mut m = 0u16;
    for y in y4..y4 + h4 {
        for x in x4..x4 + w4 {
            m |= 1 << (y * 4 + x);
        }
    }
    m
}

pub(crate) fn _unused() -> Result<()> {
    unsupported("")
}

pub(crate) fn chroma_qp_for(qp: i32, offset: i32) -> i32 {
    chroma_qp((qp + offset).clamp(0, 51)) as i32
}
