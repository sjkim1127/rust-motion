//! Slice header (7.3.3).

use crate::error::{ensure, unsupported, Error, Result};
use crate::params::{Pps, Sps};
use rust_motion_bitstream::BitReader;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliceType {
    P,
    B,
    I,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mmco {
    /// difference_of_pic_nums_minus1
    ShortTermUnused(u32),
    /// long_term_pic_num
    LongTermUnused(u32),
    /// difference_of_pic_nums_minus1, long_term_frame_idx
    ShortToLong(u32, u32),
    /// max_long_term_frame_idx_plus1
    MaxLongTermIdx(u32),
    ClearAll,
    /// long_term_frame_idx of the current picture
    CurrentToLong(u32),
}

#[derive(Clone, Debug, Default)]
pub struct Marking {
    pub no_output_of_prior_pics: bool,
    pub long_term_reference: bool,
    pub adaptive: bool,
    pub ops: Vec<Mmco>,
}

/// Explicit prediction weights (7.3.3.2), defaults already substituted for absent flags.
#[derive(Clone, Debug)]
pub struct PredWeightTable {
    pub luma_log2_denom: u32,
    pub chroma_log2_denom: u32,
    /// [list][ref_idx] = (weight, offset)
    pub luma: [Vec<(i32, i32)>; 2],
    /// [list][ref_idx][cb/cr] = (weight, offset)
    pub chroma: [Vec<[(i32, i32); 2]>; 2],
}

#[derive(Clone, Debug)]
pub struct SliceHeader {
    pub nal_ref_idc: u8,
    pub idr: bool,
    pub first_mb: u32,
    pub slice_type: SliceType,
    pub pps_id: u8,
    pub frame_num: u32,
    pub idr_pic_id: u32,
    pub poc_lsb: u32,
    pub delta_poc_bottom: i32,
    pub delta_poc: [i32; 2],
    pub redundant_pic_cnt: u32,
    pub direct_spatial_mv_pred: bool,
    pub num_ref_idx: [u32; 2],
    /// (modification_of_pic_nums_idc, value)
    pub ref_mods: [Vec<(u32, u32)>; 2],
    pub pred_weights: Option<PredWeightTable>,
    pub marking: Marking,
    pub cabac_init_idc: u32,
    pub slice_qp: i32,
    pub disable_deblocking_filter_idc: u32,
    pub alpha_c0_offset: i32,
    pub beta_offset: i32,
    /// Bit position of `slice_data()` within the RBSP.
    pub data_bit_pos: usize,
}

fn parse_pred_weight_table(
    r: &mut BitReader,
    slice_type: SliceType,
    num_ref_idx: [u32; 2],
) -> Result<PredWeightTable> {
    let ld = r.read_ue()?;
    let cd = r.read_ue()?;
    ensure!(ld <= 7 && cd <= 7, "weight denominator out of range");
    let mut t = PredWeightTable {
        luma_log2_denom: ld,
        chroma_log2_denom: cd,
        luma: [Vec::new(), Vec::new()],
        chroma: [Vec::new(), Vec::new()],
    };
    let lists = if slice_type == SliceType::B { 2 } else { 1 };
    for l in 0..lists {
        for _ in 0..num_ref_idx[l] {
            let mut lw = (1 << ld, 0);
            if r.read_flag()? {
                lw = (r.read_se()?, r.read_se()?);
                ensure!(
                    (-128..=127).contains(&lw.0) && (-128..=127).contains(&lw.1),
                    "luma weight out of range"
                );
            }
            let mut cw = [(1 << cd, 0); 2];
            if r.read_flag()? {
                for c in cw.iter_mut() {
                    *c = (r.read_se()?, r.read_se()?);
                    ensure!(
                        (-128..=127).contains(&c.0) && (-128..=127).contains(&c.1),
                        "chroma weight out of range"
                    );
                }
            }
            t.luma[l].push(lw);
            t.chroma[l].push(cw);
        }
    }
    Ok(t)
}

impl SliceHeader {
    /// Parse a slice header from the RBSP of a slice NAL unit (header byte removed). Returns the
    /// header and the parameter sets it refers to.
    pub fn parse(
        rbsp: &[u8],
        nal_type: u8,
        nal_ref_idc: u8,
        spss: &[Option<Arc<Sps>>],
        ppss: &[Option<Arc<Pps>>],
    ) -> Result<(SliceHeader, Arc<Sps>, Arc<Pps>)> {
        let mut r = BitReader::new(rbsp);
        let first_mb = r.read_ue()?;
        let st = r.read_ue()?;
        let slice_type = match st % 5 {
            0 => SliceType::P,
            1 => SliceType::B,
            2 => SliceType::I,
            _ => return unsupported("SP / SI slices"),
        };
        ensure!(st <= 9, "slice_type out of range");
        let pps_id = r.read_ue()?;
        ensure!(pps_id < 256, "pps id out of range");
        let pps = ppss
            .get(pps_id as usize)
            .and_then(|p| p.clone())
            .ok_or_else(|| Error::MissingParameterSet(format!("PPS {pps_id}")))?;
        let sps = spss
            .get(pps.sps_id as usize)
            .and_then(|s| s.clone())
            .ok_or_else(|| Error::MissingParameterSet(format!("SPS {}", pps.sps_id)))?;
        let idr = nal_type == 5;
        let frame_num = r.read_bits(sps.log2_max_frame_num)?;
        if !sps.frame_mbs_only {
            let field_pic = r.read_flag()?;
            if field_pic {
                return unsupported("field pictures (PAFF, field_pic_flag = 1)");
            }
            if sps.mb_adaptive_frame_field {
                return unsupported("MBAFF (mb_adaptive_frame_field_flag = 1)");
            }
        }
        let idr_pic_id = if idr { r.read_ue()? } else { 0 };
        let mut poc_lsb = 0;
        let mut delta_poc_bottom = 0;
        let mut delta_poc = [0i32; 2];
        if sps.poc_type == 0 {
            poc_lsb = r.read_bits(sps.log2_max_poc_lsb)?;
            if pps.bottom_field_pic_order_in_frame_present {
                delta_poc_bottom = r.read_se()?;
            }
        }
        if sps.poc_type == 1 && !sps.delta_pic_order_always_zero {
            delta_poc[0] = r.read_se()?;
            if pps.bottom_field_pic_order_in_frame_present {
                delta_poc[1] = r.read_se()?;
            }
        }
        let redundant_pic_cnt = if pps.redundant_pic_cnt_present {
            r.read_ue()?
        } else {
            0
        };
        let mut direct_spatial_mv_pred = false;
        if slice_type == SliceType::B {
            direct_spatial_mv_pred = r.read_flag()?;
        }
        let mut num_ref_idx = [0u32; 2];
        if slice_type != SliceType::I {
            num_ref_idx = pps.num_ref_idx_default;
            if r.read_flag()? {
                num_ref_idx[0] = r.read_ue()?.saturating_add(1);
                if slice_type == SliceType::B {
                    num_ref_idx[1] = r.read_ue()?.saturating_add(1);
                }
            }
            if slice_type != SliceType::B {
                num_ref_idx[1] = 0;
            }
            ensure!(
                num_ref_idx[0] <= 32 && num_ref_idx[1] <= 32,
                "num_ref_idx_active out of range"
            );
        }
        let mut ref_mods: [Vec<(u32, u32)>; 2] = [Vec::new(), Vec::new()];
        if slice_type != SliceType::I {
            let lists = if slice_type == SliceType::B { 2 } else { 1 };
            for l in 0..lists {
                if r.read_flag()? {
                    loop {
                        let idc = r.read_ue()?;
                        if idc == 3 {
                            break;
                        }
                        ensure!(idc < 3, "modification_of_pic_nums_idc out of range");
                        let v = r.read_ue()?;
                        ref_mods[l].push((idc, v));
                        ensure!(
                            ref_mods[l].len() <= 66,
                            "too many reference list modifications"
                        );
                    }
                }
            }
        }
        let mut pred_weights = None;
        if (pps.weighted_pred && slice_type == SliceType::P)
            || (pps.weighted_bipred_idc == 1 && slice_type == SliceType::B)
        {
            pred_weights = Some(parse_pred_weight_table(&mut r, slice_type, num_ref_idx)?);
        }
        let mut marking = Marking::default();
        if nal_ref_idc != 0 {
            if idr {
                marking.no_output_of_prior_pics = r.read_flag()?;
                marking.long_term_reference = r.read_flag()?;
            } else {
                marking.adaptive = r.read_flag()?;
                if marking.adaptive {
                    loop {
                        let op = r.read_ue()?;
                        let m = match op {
                            0 => break,
                            1 => Mmco::ShortTermUnused(r.read_ue()?),
                            2 => Mmco::LongTermUnused(r.read_ue()?),
                            3 => {
                                let d = r.read_ue()?;
                                Mmco::ShortToLong(d, r.read_ue()?)
                            }
                            4 => Mmco::MaxLongTermIdx(r.read_ue()?),
                            5 => Mmco::ClearAll,
                            6 => Mmco::CurrentToLong(r.read_ue()?),
                            _ => {
                                return Err(Error::Invalid(format!(
                                    "memory_management_control_operation {op}"
                                )))
                            }
                        };
                        marking.ops.push(m);
                        ensure!(marking.ops.len() <= 66, "too many MMCO commands");
                    }
                }
            }
        }
        let mut cabac_init_idc = 0;
        if pps.cabac && slice_type != SliceType::I {
            cabac_init_idc = r.read_ue()?;
            ensure!(cabac_init_idc <= 2, "cabac_init_idc out of range");
        }
        let slice_qp = pps.pic_init_qp.saturating_add(r.read_se()?);
        ensure!((0..=51).contains(&slice_qp), "slice QP out of range");
        let mut disable_deblocking_filter_idc = 0;
        let mut alpha_c0_offset = 0;
        let mut beta_offset = 0;
        if pps.deblocking_filter_control_present {
            disable_deblocking_filter_idc = r.read_ue()?;
            ensure!(
                disable_deblocking_filter_idc <= 2,
                "disable_deblocking_filter_idc"
            );
            if disable_deblocking_filter_idc != 1 {
                alpha_c0_offset = r.read_se()?.saturating_mul(2);
                beta_offset = r.read_se()?.saturating_mul(2);
                ensure!(
                    (-12..=12).contains(&alpha_c0_offset) && (-12..=12).contains(&beta_offset),
                    "deblocking offsets out of range"
                );
            }
        }
        let hdr = SliceHeader {
            nal_ref_idc,
            idr,
            first_mb,
            slice_type,
            pps_id: pps_id as u8,
            frame_num,
            idr_pic_id,
            poc_lsb,
            delta_poc_bottom,
            delta_poc,
            redundant_pic_cnt,
            direct_spatial_mv_pred,
            num_ref_idx,
            ref_mods,
            pred_weights,
            marking,
            cabac_init_idc,
            slice_qp,
            disable_deblocking_filter_idc,
            alpha_c0_offset,
            beta_offset,
            data_bit_pos: r.position(),
        };
        Ok((hdr, sps, pps))
    }

    /// First-slice-of-picture detection (7.4.1.2.4).
    pub fn starts_new_picture(&self, prev: &SliceHeader) -> bool {
        self.frame_num != prev.frame_num
            || self.pps_id != prev.pps_id
            || (self.nal_ref_idc == 0) != (prev.nal_ref_idc == 0)
            || self.idr != prev.idr
            || (self.idr && self.idr_pic_id != prev.idr_pic_id)
            || self.poc_lsb != prev.poc_lsb
            || self.delta_poc_bottom != prev.delta_poc_bottom
            || self.delta_poc != prev.delta_poc
    }
}
