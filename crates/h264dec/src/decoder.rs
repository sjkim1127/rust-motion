//! Top-level decoder: NAL handling, picture boundaries, POC, reference marking, DPB and output.

use crate::deblock::deblock_picture;
use crate::error::{ensure, invalid, unsupported, Error, Result};
use crate::frame::{Frame, PicState, RefPic, SliceInfo};
use crate::params::{ColorInfo, Pps, Sps};
use crate::slice::{Mmco, SliceHeader, SliceType};
use crate::slicedec::SliceDecoder;
use crate::Picture;
use rust_motion_bitstream::{annexb_nals, length_prefixed_nals, unescape_rbsp};
use std::collections::VecDeque;
use std::sync::Arc;

struct DpbEntry {
    frame: Arc<Frame>,
    frame_num: u32,
    short_term: bool,
    long_term: bool,
    long_idx: u32,
    needed_for_output: bool,
    pts: i64,
    key: bool,
    sps: Arc<Sps>,
}

impl DpbEntry {
    fn is_ref(&self) -> bool {
        self.short_term || self.long_term
    }
}

struct CurPic {
    hdr: SliceHeader,
    sps: Arc<Sps>,
    frame: Frame,
    state: PicState,
    pts: i64,
    poc: i32,
    top: i32,
    bottom: i32,
    poc_msb: i32,
    frame_num_offset: i32,
    slices: u32,
}

/// Candidate reference picture used while building reference picture lists.
#[derive(Clone)]
struct Cand {
    frame: Arc<Frame>,
    poc: i32,
    long_term: bool,
    /// PicNum (short-term) or LongTermPicNum (long-term).
    num: i32,
}

/// H.264 / AVC decoder.
pub struct Decoder {
    spss: Vec<Option<Arc<Sps>>>,
    ppss: Vec<Option<Arc<Pps>>>,
    nal_length_size: Option<usize>,
    cur: Option<CurPic>,
    dpb: Vec<DpbEntry>,
    out_queue: VecDeque<Picture>,
    next_id: i32,
    active_sps: Option<Arc<Sps>>,
    max_long_idx: Option<u32>,
    // POC / frame_num state
    prev_poc_msb: i32,
    prev_poc_lsb: i32,
    prev_frame_num: u32,
    prev_frame_num_offset: i32,
    prev_ref_frame_num: u32,
    pending_error: Option<Error>,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub fn new() -> Self {
        Decoder {
            spss: vec![None; 32],
            ppss: vec![None; 256],
            nal_length_size: None,
            cur: None,
            dpb: Vec::new(),
            out_queue: VecDeque::new(),
            next_id: 1,
            active_sps: None,
            max_long_idx: None,
            prev_poc_msb: 0,
            prev_poc_lsb: 0,
            prev_frame_num: 0,
            prev_frame_num_offset: 0,
            prev_ref_frame_num: 0,
            pending_error: None,
        }
    }

    /// Create a decoder from an `avcC` (AVCDecoderConfigurationRecord) box payload.
    pub fn from_avcc(avcc: &[u8]) -> Result<Self> {
        let mut d = Decoder::new();
        d.configure_avcc(avcc)?;
        Ok(d)
    }

    /// Parse an `avcC` record: SPS / PPS and the NAL length size used by [`Decoder::decode`].
    pub fn configure_avcc(&mut self, avcc: &[u8]) -> Result<()> {
        ensure!(avcc.len() >= 7, "avcC too short");
        ensure!(avcc[0] == 1, "unsupported avcC version {}", avcc[0]);
        self.nal_length_size = Some((avcc[4] & 3) as usize + 1);
        let n_sps = (avcc[5] & 0x1f) as usize;
        let mut pos = 6;
        let read_sets = |this: &mut Self, count: usize, pos: &mut usize| -> Result<()> {
            for _ in 0..count {
                ensure!(*pos + 2 <= avcc.len(), "avcC truncated");
                let len = u16::from_be_bytes([avcc[*pos], avcc[*pos + 1]]) as usize;
                *pos += 2;
                ensure!(*pos + len <= avcc.len(), "avcC truncated");
                this.handle_nal(&avcc[*pos..*pos + len], 0)?;
                *pos += len;
            }
            Ok(())
        };
        read_sets(self, n_sps, &mut pos)?;
        ensure!(pos < avcc.len(), "avcC truncated");
        let n_pps = avcc[pos] as usize;
        pos += 1;
        read_sets(self, n_pps, &mut pos)?;
        Ok(())
    }

    /// Length of NAL length prefixes (from avcC), or `None` for Annex-B input.
    pub fn nal_length_size(&self) -> Option<usize> {
        self.nal_length_size
    }

    /// Decode one access unit (Annex-B or length-prefixed per configuration; a byte stream with
    /// several complete access units is accepted too). Returns the pictures that became ready for
    /// output, in output order. `pts` travels with the picture of this access unit.
    ///
    /// On an error the remaining NAL units of the call are still processed (so decoding can
    /// resynchronise); the first error is returned and pictures finished meanwhile are returned by
    /// the next call.
    pub fn decode(&mut self, data: &[u8], pts: i64) -> Result<Vec<Picture>> {
        let nals = match self.nal_length_size {
            Some(n) => length_prefixed_nals(data, n)?,
            None => annexb_nals(data),
        };
        let mut first_err = self.pending_error.take();
        for nal in nals {
            if let Err(e) = self.handle_nal(nal, pts) {
                first_err.get_or_insert(e);
            }
        }
        if let Err(e) = self.finish_picture() {
            first_err.get_or_insert(e);
        }
        if let Some(e) = first_err {
            self.pending_error = None;
            return Err(e);
        }
        Ok(self.out_queue.drain(..).collect())
    }

    /// Output all remaining pictures (end of stream) and reset the reference state.
    pub fn flush(&mut self) -> Vec<Picture> {
        if let Err(e) = self.finish_picture() {
            self.pending_error.get_or_insert(e);
        }
        self.flush_dpb();
        self.out_queue.drain(..).collect()
    }

    /// First error recorded by [`Decoder::flush`] (if any).
    pub fn take_error(&mut self) -> Option<Error> {
        self.pending_error.take()
    }

    fn handle_nal(&mut self, nal: &[u8], pts: i64) -> Result<()> {
        if nal.is_empty() {
            return Ok(());
        }
        if nal[0] & 0x80 != 0 {
            return invalid("forbidden_zero_bit set");
        }
        let ref_idc = (nal[0] >> 5) & 3;
        let nal_type = nal[0] & 0x1f;
        match nal_type {
            1 | 5 => self.handle_slice(nal, nal_type, ref_idc, pts),
            2..=4 => unsupported("data partitioning (NAL unit types 2-4)"),
            7 => {
                let sps = Sps::parse(&unescape_rbsp(&nal[1..]))?;
                let id = sps.id as usize;
                self.spss[id] = Some(Arc::new(sps));
                Ok(())
            }
            8 => {
                let pps = Pps::parse(&unescape_rbsp(&nal[1..]))?;
                let id = pps.id as usize;
                self.ppss[id] = Some(Arc::new(pps));
                Ok(())
            }
            10 | 11 => self.finish_picture(),
            // AUD, SEI, filler data, SPS extension, prefix / subset SPS / extension slices (SVC/MVC
            // enhancement layers are ignored: only the base layer is decoded) and reserved types.
            _ => Ok(()),
        }
    }

    fn handle_slice(&mut self, nal: &[u8], nal_type: u8, ref_idc: u8, pts: i64) -> Result<()> {
        let rbsp = unescape_rbsp(&nal[1..]);
        let (hdr, sps, pps) = SliceHeader::parse(&rbsp, nal_type, ref_idc, &self.spss, &self.ppss)?;
        if hdr.redundant_pic_cnt > 0 {
            // Redundant coded pictures are ignored (the primary pictures are decoded).
            return Ok(());
        }
        if let Some(cur) = &self.cur {
            if hdr.starts_new_picture(&cur.hdr) {
                self.finish_picture()?;
            }
        }
        if self.cur.is_none() {
            self.start_picture(&hdr, &sps, pts)?;
        }
        let refs = self.build_ref_lists(&hdr, &sps)?;
        let Some(cur) = self.cur.as_mut() else {
            return invalid("no current picture");
        };
        // The picture's buffers are sized from the SPS active when it started. Every slice of a
        // picture must use that SPS; a slice whose PPS points at an SPS of another size would
        // write macroblocks past the end of those buffers.
        ensure!(
            sps.mb_width == cur.sps.mb_width && sps.mb_height == cur.sps.mb_height,
            "slice uses a sequence parameter set with a different picture size than its picture"
        );
        let slice_idx = cur.state.slices.len() as i32;
        cur.state.slices.push(SliceInfo {
            disable_deblocking_filter_idc: hdr.disable_deblocking_filter_idc,
            alpha_offset: hdr.alpha_c0_offset,
            beta_offset: hdr.beta_offset,
            chroma_qp_offset: pps.chroma_qp_index_offset,
        });
        cur.slices += 1;
        let poc = cur.poc;
        let mut sd = SliceDecoder::new(
            &sps,
            &pps,
            &hdr,
            &rbsp,
            &mut cur.state,
            &mut cur.frame,
            &refs,
            poc,
            slice_idx,
        )?;
        sd.decode()
    }

    // ------------------------------------------------------------------ picture start / POC

    fn start_picture(&mut self, hdr: &SliceHeader, sps: &Arc<Sps>, pts: i64) -> Result<()> {
        let changed = self.active_sps.as_ref().is_none_or(|a| {
            a.mb_width != sps.mb_width
                || a.mb_height != sps.mb_height
                || a.max_num_ref_frames != sps.max_num_ref_frames
                || a.crop != sps.crop
        });
        if changed {
            self.flush_dpb();
            self.active_sps = Some(sps.clone());
        } else if hdr.idr {
            self.active_sps = Some(sps.clone());
        }
        if !hdr.idr {
            let max = 1u32 << sps.log2_max_frame_num;
            if hdr.frame_num != self.prev_ref_frame_num
                && hdr.frame_num != (self.prev_ref_frame_num + 1) % max
            {
                self.fill_frame_num_gap(hdr, sps)?;
            }
        }
        let (top, bottom, msb, fno) = self.compute_poc(hdr, sps)?;
        let poc = top.min(bottom);
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let mut frame = Frame::new(id, sps.mb_width as usize, sps.mb_height as usize);
        frame.poc = poc;
        self.cur = Some(CurPic {
            hdr: hdr.clone(),
            sps: sps.clone(),
            frame,
            state: PicState::new(sps.mb_width as usize, sps.mb_height as usize),
            pts,
            poc,
            top,
            bottom,
            poc_msb: msb,
            frame_num_offset: fno,
            slices: 0,
        });
        Ok(())
    }

    /// Returns (top, bottom, poc_msb, frame_num_offset).
    ///
    /// Conforming streams keep every picture order count within `i32`, but a corrupt stream can
    /// push any of these sums past it (large `delta_poc_*` or `offset_for_*` values, or offsets
    /// that keep growing across pictures). The arithmetic is done in `i128`, where none of it can
    /// overflow, and each result is checked.
    fn compute_poc(&self, hdr: &SliceHeader, sps: &Sps) -> Result<(i32, i32, i32, i32)> {
        fn narrow(v: i128) -> Result<i32> {
            i32::try_from(v).map_err(|_| Error::Invalid("picture order count out of range".into()))
        }
        let max_fn = 1i128 << sps.log2_max_frame_num;
        let frame_num = i128::from(hdr.frame_num);
        match sps.poc_type {
            0 => {
                let (pm, pl) = if hdr.idr {
                    (0, 0)
                } else {
                    (i128::from(self.prev_poc_msb), i128::from(self.prev_poc_lsb))
                };
                let max_lsb = 1i128 << sps.log2_max_poc_lsb;
                let lsb = i128::from(hdr.poc_lsb);
                let msb = if lsb < pl && pl - lsb >= max_lsb / 2 {
                    pm + max_lsb
                } else if lsb > pl && lsb - pl > max_lsb / 2 {
                    pm - max_lsb
                } else {
                    pm
                };
                let top = msb + lsb;
                let bottom = top + i128::from(hdr.delta_poc_bottom);
                Ok((narrow(top)?, narrow(bottom)?, narrow(msb)?, 0))
            }
            1 | 2 => {
                let fno = if hdr.idr {
                    0
                } else if i128::from(self.prev_frame_num) > frame_num {
                    i128::from(self.prev_frame_num_offset) + max_fn
                } else {
                    i128::from(self.prev_frame_num_offset)
                };
                if sps.poc_type == 2 {
                    let temp = if hdr.idr {
                        0
                    } else if hdr.nal_ref_idc == 0 {
                        2 * (fno + frame_num) - 1
                    } else {
                        2 * (fno + frame_num)
                    };
                    let temp = narrow(temp)?;
                    return Ok((temp, temp, 0, narrow(fno)?));
                }
                let n = sps.offset_for_ref_frame.len() as i128;
                let mut abs = if n != 0 { fno + frame_num } else { 0 };
                if hdr.nal_ref_idc == 0 && abs > 0 {
                    abs -= 1;
                }
                let mut expected = 0i128;
                if abs > 0 {
                    let cycle = (abs - 1) / n;
                    let in_cycle = (abs - 1) % n;
                    let per_cycle: i128 = sps
                        .offset_for_ref_frame
                        .iter()
                        .map(|&o| i128::from(o))
                        .sum();
                    expected = cycle * per_cycle;
                    for &offset in &sps.offset_for_ref_frame[..=in_cycle as usize] {
                        expected += i128::from(offset);
                    }
                }
                if hdr.nal_ref_idc == 0 {
                    expected += i128::from(sps.offset_for_non_ref_pic);
                }
                let top = expected + i128::from(hdr.delta_poc[0]);
                let bottom = top
                    + i128::from(sps.offset_for_top_to_bottom_field)
                    + i128::from(hdr.delta_poc[1]);
                Ok((narrow(top)?, narrow(bottom)?, 0, narrow(fno)?))
            }
            _ => invalid("pic_order_cnt_type"),
        }
    }

    fn fill_frame_num_gap(&mut self, hdr: &SliceHeader, sps: &Arc<Sps>) -> Result<()> {
        let max = 1u32 << sps.log2_max_frame_num;
        // `prev_ref_frame_num` can come from an earlier SPS with a larger `MaxFrameNum`, so it is
        // reduced first; otherwise the subtraction below underflows.
        let prev = self.prev_ref_frame_num % max;
        let mut missing = (hdr.frame_num + max - prev - 1) % max;
        // Only the most recent frames can still matter for reference.
        let keep = sps.max_num_ref_frames.max(1);
        let mut fnum = (prev + 1) % max;
        if missing > keep {
            fnum = (fnum + (missing - keep)) % max;
            missing = keep;
        }
        let template = self
            .dpb
            .iter()
            .max_by_key(|e| e.frame.id)
            .map(|e| e.frame.clone());
        for _ in 0..missing {
            self.sliding_window(fnum, sps);
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
            let mut f = match &template {
                Some(t) => (**t).clone(),
                None => Frame::new(id, sps.mb_width as usize, sps.mb_height as usize),
            };
            f.id = id;
            for i in 0..f.motion.intra.len() {
                f.motion.intra[i] = true;
            }
            self.dpb.push(DpbEntry {
                frame: Arc::new(f),
                frame_num: fnum,
                short_term: true,
                long_term: false,
                long_idx: 0,
                needed_for_output: false,
                pts: 0,
                key: false,
                sps: sps.clone(),
            });
            fnum = (fnum + 1) % max;
        }
        self.prev_ref_frame_num = (hdr.frame_num + max - 1) % max;
        self.prev_frame_num = self.prev_ref_frame_num;
        Ok(())
    }

    // ------------------------------------------------------------------ reference lists

    fn frame_num_wrap(&self, fnum: u32, cur_fn: u32, sps: &Sps) -> i32 {
        if fnum > cur_fn {
            fnum as i32 - (1i32 << sps.log2_max_frame_num)
        } else {
            fnum as i32
        }
    }

    fn build_ref_lists(&self, hdr: &SliceHeader, sps: &Sps) -> Result<[Vec<RefPic>; 2]> {
        if hdr.slice_type == SliceType::I {
            return Ok([Vec::new(), Vec::new()]);
        }
        let cur_poc = self.cur.as_ref().map_or(0, |c| c.poc);
        let mut shorts: Vec<Cand> = Vec::new();
        let mut longs: Vec<Cand> = Vec::new();
        for e in &self.dpb {
            if e.short_term {
                shorts.push(Cand {
                    frame: e.frame.clone(),
                    poc: e.frame.poc,
                    long_term: false,
                    num: self.frame_num_wrap(e.frame_num, hdr.frame_num, sps),
                });
            } else if e.long_term {
                longs.push(Cand {
                    frame: e.frame.clone(),
                    poc: e.frame.poc,
                    long_term: true,
                    num: e.long_idx as i32,
                });
            }
        }
        longs.sort_by_key(|c| c.num);
        let mut lists: [Vec<Cand>; 2] = [Vec::new(), Vec::new()];
        if hdr.slice_type == SliceType::P {
            shorts.sort_by_key(|c| std::cmp::Reverse(c.num));
            lists[0] = shorts.into_iter().chain(longs).collect();
        } else {
            let mut before: Vec<Cand> =
                shorts.iter().filter(|c| c.poc < cur_poc).cloned().collect();
            let mut after: Vec<Cand> = shorts
                .iter()
                .filter(|c| c.poc >= cur_poc)
                .cloned()
                .collect();
            before.sort_by_key(|c| std::cmp::Reverse(c.poc));
            after.sort_by_key(|c| c.poc);
            lists[0] = before
                .iter()
                .chain(after.iter())
                .chain(longs.iter())
                .cloned()
                .collect();
            lists[1] = after
                .iter()
                .chain(before.iter())
                .chain(longs.iter())
                .cloned()
                .collect();
            if lists[1].len() > 1
                && lists[0].len() == lists[1].len()
                && lists[0]
                    .iter()
                    .zip(&lists[1])
                    .all(|(a, b)| a.frame.id == b.frame.id)
            {
                lists[1].swap(0, 1);
            }
        }
        let max_pic_num = 1i32 << sps.log2_max_frame_num;
        let mut out: [Vec<RefPic>; 2] = [Vec::new(), Vec::new()];
        let nlists = if hdr.slice_type == SliceType::B { 2 } else { 1 };
        for l in 0..nlists {
            let active = hdr.num_ref_idx[l] as usize;
            let all: Vec<Cand> = lists[l].clone();
            let mut list: Vec<Option<Cand>> = all.iter().take(active).cloned().map(Some).collect();
            list.resize(active + 1, None);
            let mut pred = hdr.frame_num as i32;
            let mut ref_idx = 0usize;
            for &(idc, val) in &hdr.ref_mods[l] {
                if ref_idx >= active {
                    break;
                }
                let target: Option<Cand>;
                let (is_long, num);
                if idc < 2 {
                    let diff = val as i32 + 1;
                    let no_wrap = if idc == 0 {
                        if pred - diff < 0 {
                            pred - diff + max_pic_num
                        } else {
                            pred - diff
                        }
                    } else if pred + diff >= max_pic_num {
                        pred + diff - max_pic_num
                    } else {
                        pred + diff
                    };
                    pred = no_wrap;
                    num = if no_wrap > hdr.frame_num as i32 {
                        no_wrap - max_pic_num
                    } else {
                        no_wrap
                    };
                    is_long = false;
                    target = self
                        .dpb
                        .iter()
                        .find(|e| {
                            e.short_term
                                && self.frame_num_wrap(e.frame_num, hdr.frame_num, sps) == num
                        })
                        .map(|e| Cand {
                            frame: e.frame.clone(),
                            poc: e.frame.poc,
                            long_term: false,
                            num,
                        });
                } else {
                    num = val as i32;
                    is_long = true;
                    target = self
                        .dpb
                        .iter()
                        .find(|e| e.long_term && e.long_idx as i32 == num)
                        .map(|e| Cand {
                            frame: e.frame.clone(),
                            poc: e.frame.poc,
                            long_term: true,
                            num,
                        });
                }
                let Some(t) = target else {
                    return invalid("reference list modification refers to a missing picture");
                };
                for c in (ref_idx + 1..=active).rev() {
                    list[c] = list[c - 1].clone();
                }
                list[ref_idx] = Some(t);
                ref_idx += 1;
                let mut n_idx = ref_idx;
                for c in ref_idx..=active {
                    let keep = match &list[c] {
                        Some(e) => !(e.long_term == is_long && e.num == num),
                        None => true,
                    };
                    if keep {
                        list[n_idx] = list[c].clone();
                        n_idx += 1;
                    }
                }
            }
            list.truncate(active);
            let first = list.iter().flatten().next().cloned();
            let Some(first) = first else {
                return invalid("no reference pictures available");
            };
            out[l] = list
                .into_iter()
                .map(|c| {
                    let c = c.unwrap_or_else(|| first.clone());
                    RefPic {
                        poc: c.poc,
                        long_term: c.long_term,
                        frame: c.frame,
                    }
                })
                .collect();
        }
        Ok(out)
    }

    // ------------------------------------------------------------------ picture end

    fn sliding_window(&mut self, cur_frame_num: u32, sps: &Sps) {
        let max_refs = sps.max_num_ref_frames.max(1) as usize;
        loop {
            let n = self.dpb.iter().filter(|e| e.is_ref()).count();
            if n < max_refs {
                break;
            }
            let victim = self
                .dpb
                .iter()
                .enumerate()
                .filter(|(_, e)| e.short_term)
                .min_by_key(|(_, e)| self.frame_num_wrap(e.frame_num, cur_frame_num, sps))
                .map(|(i, _)| i);
            match victim {
                Some(i) => self.dpb[i].short_term = false,
                None => break,
            }
        }
        self.dpb.retain(|e| e.is_ref() || e.needed_for_output);
    }

    fn finish_picture(&mut self) -> Result<()> {
        let Some(mut cur) = self.cur.take() else {
            return Ok(());
        };
        let sps = cur.sps.clone();
        deblock_picture(&mut cur.frame, &cur.state);
        let total = cur.state.mb_w * cur.state.mb_h;
        let mut result = Ok(());
        if cur.state.mbs.iter().filter(|m| m.slice >= 0).count() < total {
            result = invalid("picture is missing macroblocks (concealed)");
            self.conceal(&mut cur);
        }
        cur.frame.motion.intra.iter_mut().for_each(|_| {});
        let hdr = cur.hdr.clone();
        let mut poc = cur.poc;
        let mut frame_num = hdr.frame_num;
        let mut mmco5 = false;
        let is_ref = hdr.nal_ref_idc != 0;
        let mut long_idx: Option<u32> = None;
        let mut flush_all = hdr.idr;
        if is_ref {
            if hdr.idr {
                for e in self.dpb.iter_mut() {
                    e.short_term = false;
                    e.long_term = false;
                }
                self.max_long_idx = if hdr.marking.long_term_reference {
                    Some(0)
                } else {
                    None
                };
                if hdr.marking.long_term_reference {
                    long_idx = Some(0);
                }
            } else if hdr.marking.adaptive {
                for op in &hdr.marking.ops {
                    match *op {
                        Mmco::ShortTermUnused(d) => {
                            let pn = hdr.frame_num as i32 - (d as i32 + 1);
                            let fnw = |e: &DpbEntry| {
                                self.frame_num_wrap(e.frame_num, hdr.frame_num, &sps)
                            };
                            if let Some(i) =
                                self.dpb.iter().position(|e| e.short_term && fnw(e) == pn)
                            {
                                self.dpb[i].short_term = false;
                            }
                        }
                        Mmco::LongTermUnused(n) => {
                            if let Some(e) =
                                self.dpb.iter_mut().find(|e| e.long_term && e.long_idx == n)
                            {
                                e.long_term = false;
                            }
                        }
                        Mmco::ShortToLong(d, idx) => {
                            let pn = hdr.frame_num as i32 - (d as i32 + 1);
                            for e in self.dpb.iter_mut() {
                                if e.long_term && e.long_idx == idx {
                                    e.long_term = false;
                                }
                            }
                            let pos = self.dpb.iter().position(|e| {
                                e.short_term
                                    && self.frame_num_wrap(e.frame_num, hdr.frame_num, &sps) == pn
                            });
                            if let Some(i) = pos {
                                self.dpb[i].short_term = false;
                                self.dpb[i].long_term = true;
                                self.dpb[i].long_idx = idx;
                            }
                        }
                        Mmco::MaxLongTermIdx(v) => {
                            self.max_long_idx = v.checked_sub(1);
                            let max = self.max_long_idx;
                            for e in self.dpb.iter_mut() {
                                if e.long_term && max.is_none_or(|m| e.long_idx > m) {
                                    e.long_term = false;
                                }
                            }
                        }
                        Mmco::ClearAll => {
                            for e in self.dpb.iter_mut() {
                                e.short_term = false;
                                e.long_term = false;
                            }
                            self.max_long_idx = None;
                            mmco5 = true;
                        }
                        Mmco::CurrentToLong(idx) => {
                            for e in self.dpb.iter_mut() {
                                if e.long_term && e.long_idx == idx {
                                    e.long_term = false;
                                }
                            }
                            long_idx = Some(idx);
                        }
                    }
                }
            } else {
                self.sliding_window(hdr.frame_num, &sps);
            }
        }
        if mmco5 {
            let temp = cur.top.min(cur.bottom);
            cur.top -= temp;
            cur.bottom -= temp;
            poc = cur.top.min(cur.bottom);
            frame_num = 0;
            flush_all = true;
        }
        // POC / frame_num state for the following pictures.
        if is_ref {
            if mmco5 {
                self.prev_poc_msb = 0;
                self.prev_poc_lsb = cur.top;
            } else {
                self.prev_poc_msb = cur.poc_msb;
                self.prev_poc_lsb = hdr.poc_lsb as i32;
            }
            self.prev_ref_frame_num = frame_num;
        }
        self.prev_frame_num = frame_num;
        self.prev_frame_num_offset = if mmco5 { 0 } else { cur.frame_num_offset };
        cur.frame.poc = poc;
        let frame = Arc::new(cur.frame);
        if flush_all {
            self.flush_dpb();
        }
        // Bound the number of reference frames (non-conforming adaptive marking).
        let max_refs = sps.max_num_ref_frames.max(1) as usize;
        while self.dpb.iter().filter(|e| e.is_ref()).count() >= max_refs + usize::from(is_ref)
            && is_ref
        {
            let victim = self
                .dpb
                .iter()
                .enumerate()
                .filter(|(_, e)| e.short_term)
                .min_by_key(|(_, e)| self.frame_num_wrap(e.frame_num, hdr.frame_num, &sps))
                .map(|(i, _)| i);
            match victim {
                Some(i) => self.dpb[i].short_term = false,
                None => break,
            }
        }
        self.dpb.retain(|e| e.is_ref() || e.needed_for_output);
        let dpb_size = sps.dpb_size();
        let entry = DpbEntry {
            frame,
            frame_num,
            short_term: is_ref && long_idx.is_none(),
            long_term: is_ref && long_idx.is_some(),
            long_idx: long_idx.unwrap_or(0),
            needed_for_output: true,
            pts: cur.pts,
            key: hdr.idr,
            sps: sps.clone(),
        };
        // C.4.5.2: non-reference picture with the lowest POC is output directly when the DPB is full.
        while self.dpb.len() >= dpb_size {
            let lowest_waiting = self
                .dpb
                .iter()
                .filter(|e| e.needed_for_output)
                .map(|e| e.frame.poc)
                .min();
            if !entry.is_ref() && lowest_waiting.is_none_or(|p| poc < p) {
                self.output_entry(&entry);
                return result;
            }
            if !self.bump() {
                break;
            }
        }
        self.dpb.push(entry);
        if let Some(n) = sps.num_reorder_frames {
            while self.dpb.iter().filter(|e| e.needed_for_output).count() > n as usize {
                if !self.bump() {
                    break;
                }
            }
        }
        result
    }

    /// Conceal macroblocks that were not decoded by copying the co-located area of a reference.
    fn conceal(&self, cur: &mut CurPic) {
        let src = self
            .dpb
            .iter()
            .filter(|e| e.frame.mb_w == cur.frame.mb_w && e.frame.mb_h == cur.frame.mb_h)
            .max_by_key(|e| e.frame.id)
            .map(|e| e.frame.clone());
        let Some(src) = src else { return };
        let (w, stride, cstride) = (cur.state.mb_w, cur.frame.stride(), cur.frame.cstride());
        for mb in 0..cur.state.mbs.len() {
            if cur.state.mbs[mb].slice >= 0 {
                continue;
            }
            let (mx, my) = (mb % w, mb / w);
            for j in 0..16 {
                let o = (my * 16 + j) * stride + mx * 16;
                cur.frame.y[o..o + 16].copy_from_slice(&src.y[o..o + 16]);
            }
            for j in 0..8 {
                let o = (my * 8 + j) * cstride + mx * 8;
                cur.frame.u[o..o + 8].copy_from_slice(&src.u[o..o + 8]);
                cur.frame.v[o..o + 8].copy_from_slice(&src.v[o..o + 8]);
            }
        }
    }

    /// Output the waiting picture with the smallest POC. Returns false if none is waiting.
    fn bump(&mut self) -> bool {
        let Some(i) = self
            .dpb
            .iter()
            .enumerate()
            .filter(|(_, e)| e.needed_for_output)
            .min_by_key(|(_, e)| e.frame.poc)
            .map(|(i, _)| i)
        else {
            return false;
        };
        self.dpb[i].needed_for_output = false;
        let pic = make_picture(&self.dpb[i]);
        self.out_queue.push_back(pic);
        if !self.dpb[i].is_ref() {
            self.dpb.remove(i);
        }
        true
    }

    fn output_entry(&mut self, e: &DpbEntry) {
        self.out_queue.push_back(make_picture(e));
    }

    /// Output every waiting picture in POC order and empty the DPB.
    fn flush_dpb(&mut self) {
        while self.bump() {}
        self.dpb.clear();
    }
}

fn make_picture(e: &DpbEntry) -> Picture {
    let sps = &e.sps;
    let f = &e.frame;
    let (w, h) = sps.cropped_size();
    let (w, h) = (w as usize, h as usize);
    let (cw, ch) = (w / 2, h / 2);
    let [cl, _, ct, _] = sps.crop;
    let (cl, ct) = (cl as usize, ct as usize);
    let stride = f.stride();
    let cstride = f.cstride();
    let mut y = Vec::with_capacity(w * h);
    for j in 0..h {
        let o = (ct + j) * stride + cl;
        y.extend_from_slice(&f.y[o..o + w]);
    }
    let mut u = Vec::with_capacity(cw * ch);
    let mut v = Vec::with_capacity(cw * ch);
    for j in 0..ch {
        let o = (ct / 2 + j) * cstride + cl / 2;
        u.extend_from_slice(&f.u[o..o + cw]);
        v.extend_from_slice(&f.v[o..o + cw]);
    }
    Picture {
        width: w as u32,
        height: h as u32,
        chroma_width: cw as u32,
        chroma_height: ch as u32,
        y,
        u,
        v,
        y_stride: w,
        uv_stride: cw,
        pts: e.pts,
        poc: f.poc,
        key: e.key,
        color: sps.color.unwrap_or(ColorInfo {
            full_range: false,
            primaries: 2,
            transfer: 2,
            matrix: 2,
        }),
        sar: sps.sar,
    }
}
