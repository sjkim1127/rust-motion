//! Decoded picture storage and per-macroblock side information.

use std::sync::Arc;

/// Motion data kept with a decoded picture (used by direct prediction of later pictures).
#[derive(Clone, Default)]
pub(crate) struct Motion {
    /// `[mb * 16 + raster 4x4 block][list][component]`
    pub mv: Vec<[[i16; 2]; 2]>,
    /// `[mb][list][8x8 block]`, -1 when the list is unused.
    pub ref_idx: Vec<[[i8; 4]; 2]>,
    /// Identity (`Frame::id`) of the referenced picture, `[mb][list][8x8 block]`, -1 when unused.
    pub ref_pic: Vec<[[i32; 4]; 2]>,
    pub intra: Vec<bool>,
}

impl Motion {
    pub fn new(mbs: usize) -> Self {
        Motion {
            mv: vec![[[0; 2]; 2]; mbs * 16],
            ref_idx: vec![[[-1; 4]; 2]; mbs],
            ref_pic: vec![[[-1; 4]; 2]; mbs],
            intra: vec![true; mbs],
        }
    }
}

/// A decoded frame (full macroblock-aligned size, uncropped).
#[derive(Clone)]
pub(crate) struct Frame {
    pub id: i32,
    pub mb_w: usize,
    pub mb_h: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    pub poc: i32,
    pub motion: Motion,
}

impl Frame {
    pub fn new(id: i32, mb_w: usize, mb_h: usize) -> Self {
        Frame {
            id,
            mb_w,
            mb_h,
            y: vec![128; mb_w * mb_h * 256],
            u: vec![128; mb_w * mb_h * 64],
            v: vec![128; mb_w * mb_h * 64],
            poc: 0,
            motion: Motion::new(mb_w * mb_h),
        }
    }
    pub fn stride(&self) -> usize {
        self.mb_w * 16
    }
    pub fn cstride(&self) -> usize {
        self.mb_w * 8
    }
}

/// A reference picture as seen by the slice decoder.
#[derive(Clone)]
pub(crate) struct RefPic {
    pub frame: Arc<Frame>,
    pub poc: i32,
    pub long_term: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MbKind {
    I4x4,
    I8x8,
    I16x16,
    Pcm,
    Inter,
}

#[derive(Clone, Copy)]
pub(crate) struct MbInfo {
    /// Index into `PicState::slices`; -1 = not (yet) decoded.
    pub slice: i32,
    pub kind: MbKind,
    pub qp: i8,
    /// Luma CBP bits 0..3, chroma CBP in bits 4..5.
    pub cbp: u8,
    pub chroma_mode: u8,
    /// coded_block_flag of DC blocks: bit0 luma DC (Intra16x16), bit1 Cb DC, bit2 Cr DC.
    pub dc_cbf: u8,
    pub t8x8: bool,
    pub skip: bool,
    /// B_Skip or B_Direct_16x16.
    pub direct: bool,
    /// Per 4x4 block (raster order) "contains non-zero coefficients" for deblocking.
    pub nzmask: u16,
}

impl MbInfo {
    pub const EMPTY: MbInfo = MbInfo {
        slice: -1,
        kind: MbKind::Inter,
        qp: 0,
        cbp: 0,
        chroma_mode: 0,
        dc_cbf: 0,
        t8x8: false,
        skip: false,
        direct: false,
        nzmask: 0,
    };
    pub fn intra(&self) -> bool {
        self.kind != MbKind::Inter
    }
}

/// Per-slice parameters needed after parsing (deblocking).
#[derive(Clone, Copy)]
pub(crate) struct SliceInfo {
    pub disable_deblocking_filter_idc: u32,
    pub alpha_offset: i32,
    pub beta_offset: i32,
    pub chroma_qp_offset: [i32; 2],
}

/// Per-picture macroblock side information.
pub(crate) struct PicState {
    pub mb_w: usize,
    pub mb_h: usize,
    pub mbs: Vec<MbInfo>,
    /// total_coeff (CAVLC) / coded flag (CABAC) per 4x4 block: 16 luma (raster), 4 Cb, 4 Cr.
    pub nz: Vec<[u8; 24]>,
    /// Intra 4x4 prediction modes in raster order (Intra 8x8 modes replicated).
    pub ipred: Vec<[i8; 16]>,
    /// |mvd| per `[list][raster 4x4][component]`, saturated.
    pub mvd: Vec<[[[u8; 2]; 16]; 2]>,
    /// ref_idx > 0 flag used for CABAC contexts, `[list][8x8 block]`.
    pub ref_ctx: Vec<[[u8; 4]; 2]>,
    pub slices: Vec<SliceInfo>,
    pub decoded_mbs: usize,
}

impl PicState {
    pub fn new(mb_w: usize, mb_h: usize) -> Self {
        let n = mb_w * mb_h;
        PicState {
            mb_w,
            mb_h,
            mbs: vec![MbInfo::EMPTY; n],
            nz: vec![[0; 24]; n],
            ipred: vec![[2; 16]; n],
            mvd: vec![[[[0; 2]; 16]; 2]; n],
            ref_ctx: vec![[[0; 4]; 2]; n],
            slices: Vec::new(),
            decoded_mbs: 0,
        }
    }
}
