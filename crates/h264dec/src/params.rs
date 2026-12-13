//! Sequence and picture parameter sets (7.3.2.1, 7.3.2.2, Annex E VUI subset).

use crate::error::{ensure, unsupported, Result};
use rust_motion_bitstream::BitReader;
use rust_motion_h264enc::tables::{ZIGZAG4, ZIGZAG8};

const DEFAULT_4X4_INTRA: [u8; 16] = [
    6, 13, 13, 20, 20, 20, 28, 28, 28, 28, 32, 32, 32, 37, 37, 42,
];
const DEFAULT_4X4_INTER: [u8; 16] = [
    10, 14, 14, 20, 20, 20, 24, 24, 24, 24, 27, 27, 27, 30, 30, 34,
];
const DEFAULT_8X8_INTRA: [u8; 64] = [
    6, 10, 10, 13, 11, 13, 16, 16, 16, 16, 18, 18, 18, 18, 18, 23, 23, 23, 23, 23, 23, 25, 25, 25,
    25, 25, 25, 25, 27, 27, 27, 27, 27, 27, 27, 27, 29, 29, 29, 29, 29, 29, 29, 31, 31, 31, 31, 31,
    31, 33, 33, 33, 33, 33, 36, 36, 36, 36, 38, 38, 38, 40, 40, 42,
];
const DEFAULT_8X8_INTER: [u8; 64] = [
    9, 13, 13, 15, 13, 15, 17, 17, 17, 17, 19, 19, 19, 19, 19, 21, 21, 21, 21, 21, 21, 22, 22, 22,
    22, 22, 22, 22, 24, 24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, 27,
    27, 28, 28, 28, 28, 28, 30, 30, 30, 30, 32, 32, 32, 33, 33, 35,
];

/// One scaling list as signalled in an SPS / PPS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ListSpec {
    NotPresent,
    UseDefault,
    /// Values in zig-zag scan order (16 or 64).
    Explicit(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScalingSpec {
    /// 6 lists of 4x4 then (up to) 2 lists of 8x8.
    pub lists: Vec<ListSpec>,
}

/// Effective weight scale matrices in raster order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScalingMatrices {
    /// Intra Y, Intra Cb, Intra Cr, Inter Y, Inter Cb, Inter Cr.
    pub w4: [[u8; 16]; 6],
    /// Intra Y, Inter Y.
    pub w8: [[u8; 64]; 2],
}

impl ScalingMatrices {
    pub fn flat() -> Self {
        ScalingMatrices {
            w4: [[16; 16]; 6],
            w8: [[16; 64]; 2],
        }
    }
}

fn parse_scaling_list(r: &mut BitReader, size: usize) -> Result<ListSpec> {
    let mut list = vec![0u8; size];
    let mut last = 8i32;
    let mut next = 8i32;
    let mut use_default = false;
    for j in 0..size {
        if next != 0 {
            let delta = r.read_se()?;
            ensure!(
                (-128..=127).contains(&delta),
                "scaling list delta out of range"
            );
            next = (last + delta + 256) % 256;
            use_default = j == 0 && next == 0;
        }
        list[j] = if next == 0 { last as u8 } else { next as u8 };
        last = list[j] as i32;
    }
    if use_default {
        Ok(ListSpec::UseDefault)
    } else {
        Ok(ListSpec::Explicit(list))
    }
}

fn parse_scaling_spec(r: &mut BitReader, count: usize) -> Result<ScalingSpec> {
    let mut lists = Vec::with_capacity(count);
    for i in 0..count {
        if r.read_flag()? {
            lists.push(parse_scaling_list(r, if i < 6 { 16 } else { 64 })?);
        } else {
            lists.push(ListSpec::NotPresent);
        }
    }
    Ok(ScalingSpec { lists })
}

fn default_list(i: usize) -> Vec<u8> {
    match i {
        0..=2 => DEFAULT_4X4_INTRA.to_vec(),
        3..=5 => DEFAULT_4X4_INTER.to_vec(),
        6 => DEFAULT_8X8_INTRA.to_vec(),
        _ => DEFAULT_8X8_INTER.to_vec(),
    }
}

/// Resolve signalled lists into zig-zag ordered lists using fall-back rule A (`fallback = None`)
/// or B (`fallback = Some(sps lists)`), Table 7-2.
fn resolve_lists(spec: &ScalingSpec, fallback: Option<&[Vec<u8>]>) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::with_capacity(8);
    for i in 0..8usize {
        let item = spec.lists.get(i).unwrap_or(&ListSpec::NotPresent);
        let v = match item {
            ListSpec::Explicit(v) => v.clone(),
            ListSpec::UseDefault => default_list(i),
            ListSpec::NotPresent => {
                let first_of_group = matches!(i, 0 | 3 | 6 | 7);
                if first_of_group {
                    match fallback {
                        Some(fb) => fb[i].clone(),
                        None => default_list(i),
                    }
                } else {
                    out[i - 1].clone()
                }
            }
        };
        out.push(v);
    }
    out
}

fn to_matrices(lists: &[Vec<u8>]) -> ScalingMatrices {
    let mut m = ScalingMatrices::flat();
    for i in 0..6 {
        for k in 0..16 {
            m.w4[i][ZIGZAG4[k]] = lists[i][k];
        }
    }
    for i in 0..2 {
        for k in 0..64 {
            m.w8[i][ZIGZAG8[k]] = lists[6 + i][k];
        }
    }
    m
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorInfo {
    /// `video_full_range_flag`.
    pub full_range: bool,
    pub primaries: u8,
    pub transfer: u8,
    /// `matrix_coefficients` (2 = unspecified).
    pub matrix: u8,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct Sps {
    pub profile_idc: u8,
    pub constraint_flags: u8,
    pub level_idc: u8,
    pub id: u8,
    pub chroma_format_idc: u8,
    pub log2_max_frame_num: u32,
    pub poc_type: u32,
    pub log2_max_poc_lsb: u32,
    pub delta_pic_order_always_zero: bool,
    pub offset_for_non_ref_pic: i32,
    pub offset_for_top_to_bottom_field: i32,
    pub offset_for_ref_frame: Vec<i32>,
    pub max_num_ref_frames: u32,
    pub gaps_in_frame_num_allowed: bool,
    pub mb_width: u32,
    /// Frame height in macroblocks.
    pub mb_height: u32,
    pub frame_mbs_only: bool,
    pub mb_adaptive_frame_field: bool,
    pub direct_8x8_inference: bool,
    /// Crop in luma samples: left, right, top, bottom.
    pub crop: [u32; 4],
    pub color: Option<ColorInfo>,
    pub sar: (u16, u16),
    pub num_reorder_frames: Option<u32>,
    pub max_dec_frame_buffering: Option<u32>,
    pub(crate) scaling: Option<ScalingSpec>,
}

impl Sps {
    pub fn width(&self) -> u32 {
        self.mb_width * 16
    }
    pub fn height(&self) -> u32 {
        self.mb_height * 16
    }
    pub fn cropped_size(&self) -> (u32, u32) {
        (
            self.width().saturating_sub(self.crop[0] + self.crop[1]),
            self.height().saturating_sub(self.crop[2] + self.crop[3]),
        )
    }

    /// Size of the DPB in frames (A.3.1 / E.2.1).
    pub fn dpb_size(&self) -> usize {
        let max_dpb_mbs: u32 = match self.level_idc {
            9 | 10 => 396,
            11 => {
                if self.constraint_flags & 0x10 != 0 && matches!(self.profile_idc, 66 | 77 | 88) {
                    396
                } else {
                    900
                }
            }
            12 | 13 | 20 => 2376,
            21 => 4752,
            22 | 30 => 8100,
            31 => 18000,
            32 => 20480,
            40 | 41 => 32768,
            42 => 34816,
            50 => 110_400,
            51 | 52 => 184_320,
            _ => 696_320,
        };
        let frame_mbs = (self.mb_width * self.mb_height).max(1);
        let mut n = (max_dpb_mbs / frame_mbs).clamp(1, 16) as usize;
        if let Some(m) = self.max_dec_frame_buffering {
            n = (m as usize).clamp(1, 16);
        }
        n.max(self.max_num_ref_frames as usize).max(1)
    }

    pub fn parse(rbsp: &[u8]) -> Result<Sps> {
        let mut r = BitReader::new(rbsp);
        let profile_idc = r.read_bits(8)? as u8;
        let constraint_flags = r.read_bits(8)? as u8;
        let level_idc = r.read_bits(8)? as u8;
        let id = r.read_ue()?;
        ensure!(id < 32, "sps id {id} out of range");
        let mut chroma_format_idc = 1;
        let mut scaling = None;
        if matches!(
            profile_idc,
            100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
        ) {
            chroma_format_idc = r.read_ue()?;
            ensure!(chroma_format_idc <= 3, "chroma_format_idc out of range");
            if chroma_format_idc == 3 {
                let sep = r.read_flag()?;
                if sep {
                    return unsupported("separate_colour_plane_flag (4:4:4 colour planes)");
                }
            }
            let bd_l = r.read_ue()?;
            let bd_c = r.read_ue()?;
            ensure!(bd_l <= 6 && bd_c <= 6, "bit depth out of range");
            let bypass = r.read_flag()?;
            if chroma_format_idc != 1 {
                return unsupported(format!(
                    "chroma_format_idc {chroma_format_idc} (only 4:2:0 is supported)"
                ));
            }
            if bd_l != 0 || bd_c != 0 {
                return unsupported(format!(
                    "bit depth {}/{} (only 8-bit is supported)",
                    bd_l + 8,
                    bd_c + 8
                ));
            }
            if bypass {
                return unsupported("qpprime_y_zero_transform_bypass_flag (lossless)");
            }
            if r.read_flag()? {
                scaling = Some(parse_scaling_spec(&mut r, 8)?);
            }
        }
        let log2_max_frame_num = r.read_ue()?.saturating_add(4);
        ensure!(log2_max_frame_num <= 16, "log2_max_frame_num out of range");
        let poc_type = r.read_ue()?;
        ensure!(poc_type <= 2, "pic_order_cnt_type out of range");
        let mut log2_max_poc_lsb = 0;
        let mut delta_pic_order_always_zero = false;
        let mut offset_for_non_ref_pic = 0;
        let mut offset_for_top_to_bottom_field = 0;
        let mut offset_for_ref_frame = Vec::new();
        if poc_type == 0 {
            log2_max_poc_lsb = r.read_ue()?.saturating_add(4);
            ensure!(
                log2_max_poc_lsb <= 16,
                "log2_max_pic_order_cnt_lsb out of range"
            );
        } else if poc_type == 1 {
            delta_pic_order_always_zero = r.read_flag()?;
            offset_for_non_ref_pic = r.read_se()?;
            offset_for_top_to_bottom_field = r.read_se()?;
            let n = r.read_ue()?;
            ensure!(
                n <= 255,
                "num_ref_frames_in_pic_order_cnt_cycle out of range"
            );
            for _ in 0..n {
                offset_for_ref_frame.push(r.read_se()?);
            }
        }
        let max_num_ref_frames = r.read_ue()?;
        ensure!(max_num_ref_frames <= 16, "max_num_ref_frames out of range");
        let gaps_in_frame_num_allowed = r.read_flag()?;
        let mb_width = r.read_ue()?.saturating_add(1);
        let map_units_h = r.read_ue()?.saturating_add(1);
        ensure!(
            mb_width <= 1024 && map_units_h <= 1024,
            "picture size out of range"
        );
        let frame_mbs_only = r.read_flag()?;
        // Level 6.2 allows at most 139264 macroblocks per frame; refuse absurd allocations.
        ensure!(
            mb_width * map_units_h * if frame_mbs_only { 1 } else { 2 } <= 139_264,
            "picture size exceeds the maximum level limit"
        );
        let mut mb_adaptive_frame_field = false;
        if !frame_mbs_only {
            mb_adaptive_frame_field = r.read_flag()?;
        }
        let mb_height = if frame_mbs_only {
            map_units_h
        } else {
            map_units_h * 2
        };
        let direct_8x8_inference = r.read_flag()?;
        let mut crop = [0u32; 4];
        if r.read_flag()? {
            let unit_x = 2;
            let unit_y = 2 * if frame_mbs_only { 1 } else { 2 };
            crop[0] = r.read_ue()?.saturating_mul(unit_x);
            crop[1] = r.read_ue()?.saturating_mul(unit_x);
            crop[2] = r.read_ue()?.saturating_mul(unit_y);
            crop[3] = r.read_ue()?.saturating_mul(unit_y);
            ensure!(
                crop[0].saturating_add(crop[1]) < mb_width * 16
                    && crop[2].saturating_add(crop[3]) < mb_height * 16,
                "frame cropping exceeds the picture"
            );
        }
        let mut sps = Sps {
            profile_idc,
            constraint_flags,
            level_idc,
            id: id as u8,
            chroma_format_idc: chroma_format_idc as u8,
            log2_max_frame_num,
            poc_type,
            log2_max_poc_lsb,
            delta_pic_order_always_zero,
            offset_for_non_ref_pic,
            offset_for_top_to_bottom_field,
            offset_for_ref_frame,
            max_num_ref_frames,
            gaps_in_frame_num_allowed,
            mb_width,
            mb_height,
            frame_mbs_only,
            mb_adaptive_frame_field,
            direct_8x8_inference,
            crop,
            color: None,
            sar: (0, 0),
            num_reorder_frames: None,
            max_dec_frame_buffering: None,
            scaling,
        };
        if r.read_flag()? {
            // VUI errors must not invalidate an otherwise usable SPS.
            let _ = parse_vui(&mut r, &mut sps);
        }
        Ok(sps)
    }

    /// Effective scaling matrices for this SPS alone.
    pub(crate) fn matrices(&self) -> ScalingMatrices {
        match &self.scaling {
            None => ScalingMatrices::flat(),
            Some(spec) => to_matrices(&resolve_lists(spec, None)),
        }
    }
}

fn parse_hrd(r: &mut BitReader) -> Result<()> {
    let cpb_cnt = r.read_ue()?.saturating_add(1);
    ensure!(cpb_cnt <= 32, "cpb_cnt out of range");
    r.read_bits(8)?;
    for _ in 0..cpb_cnt {
        r.read_ue()?;
        r.read_ue()?;
        r.read_flag()?;
    }
    r.read_bits(20)?;
    Ok(())
}

fn parse_vui(r: &mut BitReader, sps: &mut Sps) -> Result<()> {
    if r.read_flag()? {
        let idc = r.read_bits(8)?;
        if idc == 255 {
            let w = r.read_bits(16)? as u16;
            let h = r.read_bits(16)? as u16;
            sps.sar = (w, h);
        } else {
            const SAR: [(u16, u16); 17] = [
                (0, 0),
                (1, 1),
                (12, 11),
                (10, 11),
                (16, 11),
                (40, 33),
                (24, 11),
                (20, 11),
                (32, 11),
                (80, 33),
                (18, 11),
                (15, 11),
                (64, 33),
                (160, 99),
                (4, 3),
                (3, 2),
                (2, 1),
            ];
            if let Some(&s) = SAR.get(idc as usize) {
                sps.sar = s;
            }
        }
    }
    if r.read_flag()? {
        r.read_flag()?; // overscan_appropriate_flag
    }
    if r.read_flag()? {
        r.read_bits(3)?; // video_format
        let full_range = r.read_flag()?;
        let mut c = ColorInfo {
            full_range,
            primaries: 2,
            transfer: 2,
            matrix: 2,
        };
        if r.read_flag()? {
            c.primaries = r.read_bits(8)? as u8;
            c.transfer = r.read_bits(8)? as u8;
            c.matrix = r.read_bits(8)? as u8;
        }
        sps.color = Some(c);
    }
    if r.read_flag()? {
        r.read_ue()?;
        r.read_ue()?;
    }
    if r.read_flag()? {
        r.read_bits(32)?;
        r.read_bits(32)?;
        r.read_flag()?;
    }
    let nal_hrd = r.read_flag()?;
    if nal_hrd {
        parse_hrd(r)?;
    }
    let vcl_hrd = r.read_flag()?;
    if vcl_hrd {
        parse_hrd(r)?;
    }
    if nal_hrd || vcl_hrd {
        r.read_flag()?; // low_delay_hrd_flag
    }
    r.read_flag()?; // pic_struct_present_flag
    if r.read_flag()? {
        r.read_flag()?;
        r.read_ue()?;
        r.read_ue()?;
        r.read_ue()?;
        r.read_ue()?;
        let reorder = r.read_ue()?;
        let maxbuf = r.read_ue()?;
        if reorder <= 16 && maxbuf <= 16 {
            sps.num_reorder_frames = Some(reorder);
            sps.max_dec_frame_buffering = Some(maxbuf);
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Pps {
    pub id: u8,
    pub sps_id: u8,
    pub cabac: bool,
    pub bottom_field_pic_order_in_frame_present: bool,
    pub num_ref_idx_default: [u32; 2],
    pub weighted_pred: bool,
    pub weighted_bipred_idc: u32,
    pub pic_init_qp: i32,
    pub chroma_qp_index_offset: [i32; 2],
    pub deblocking_filter_control_present: bool,
    pub constrained_intra_pred: bool,
    pub redundant_pic_cnt_present: bool,
    pub transform_8x8_mode: bool,
    pub(crate) scaling: Option<ScalingSpec>,
}

impl Pps {
    pub fn parse(rbsp: &[u8]) -> Result<Pps> {
        let mut r = BitReader::new(rbsp);
        let id = r.read_ue()?;
        ensure!(id < 256, "pps id out of range");
        let sps_id = r.read_ue()?;
        ensure!(sps_id < 32, "sps id out of range");
        let cabac = r.read_flag()?;
        let bottom_field_pic_order_in_frame_present = r.read_flag()?;
        let groups = r.read_ue()?;
        if groups > 0 {
            return unsupported("FMO slice groups (num_slice_groups_minus1 > 0)");
        }
        let l0 = r.read_ue()?.saturating_add(1);
        let l1 = r.read_ue()?.saturating_add(1);
        ensure!(l0 <= 32 && l1 <= 32, "num_ref_idx_default out of range");
        let weighted_pred = r.read_flag()?;
        let weighted_bipred_idc = r.read_bits(2)?;
        ensure!(weighted_bipred_idc <= 2, "weighted_bipred_idc out of range");
        let pic_init_qp = r.read_se()?.saturating_add(26);
        let _qs = r.read_se()?;
        ensure!((0..=51).contains(&pic_init_qp), "pic_init_qp out of range");
        let cqo0 = r.read_se()?;
        ensure!(
            (-12..=12).contains(&cqo0),
            "chroma_qp_index_offset out of range"
        );
        let deblocking_filter_control_present = r.read_flag()?;
        let constrained_intra_pred = r.read_flag()?;
        let redundant_pic_cnt_present = r.read_flag()?;
        let mut transform_8x8_mode = false;
        let mut scaling = None;
        let mut cqo1 = cqo0;
        if r.more_rbsp_data() {
            transform_8x8_mode = r.read_flag()?;
            if r.read_flag()? {
                let count = 6 + if transform_8x8_mode { 2 } else { 0 };
                scaling = Some(parse_scaling_spec(&mut r, count)?);
            }
            cqo1 = r.read_se()?;
            ensure!(
                (-12..=12).contains(&cqo1),
                "second_chroma_qp_index_offset out of range"
            );
        }
        Ok(Pps {
            id: id as u8,
            sps_id: sps_id as u8,
            cabac,
            bottom_field_pic_order_in_frame_present,
            num_ref_idx_default: [l0, l1],
            weighted_pred,
            weighted_bipred_idc,
            pic_init_qp,
            chroma_qp_index_offset: [cqo0, cqo1],
            deblocking_filter_control_present,
            constrained_intra_pred,
            redundant_pic_cnt_present,
            transform_8x8_mode,
            scaling,
        })
    }

    /// Effective scaling matrices for a slice using this PPS with `sps` (7.4.2.2).
    pub(crate) fn matrices(&self, sps: &Sps) -> ScalingMatrices {
        match &self.scaling {
            None => sps.matrices(),
            Some(spec) => {
                let fallback = sps.scaling.as_ref().map(|s| resolve_lists(s, None));
                to_matrices(&resolve_lists(spec, fallback.as_deref()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_motion_bitstream::{annexb_nals, unescape_rbsp};

    fn sps_of(name: &str) -> Sps {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        let data = std::fs::read(p).expect("fixture");
        let nal = annexb_nals(&data)
            .into_iter()
            .find(|n| n[0] & 31 == 7)
            .expect("sps");
        Sps::parse(&unescape_rbsp(&nal[1..])).expect("parse")
    }

    #[test]
    fn sps_size_and_cropping() {
        let s = sps_of("high_crop_102x70.h264");
        assert_eq!((s.mb_width, s.mb_height), (7, 5));
        assert_eq!(s.cropped_size(), (102, 70));
        assert!(s.frame_mbs_only);
        assert!(s.num_reorder_frames.is_some());
        assert!(s.dpb_size() >= s.max_num_ref_frames as usize);
        let s = sps_of("high_tiny_18x18.h264");
        assert_eq!(s.cropped_size(), (18, 18));
    }

    #[test]
    fn default_scaling_lists_match_the_tables_of_the_standard() {
        assert_eq!(
            DEFAULT_4X4_INTRA.iter().map(|&v| v as u32).sum::<u32>(),
            6 + 13 * 2 + 20 * 3 + 28 * 4 + 32 * 3 + 37 * 2 + 42
        );
        assert_eq!(DEFAULT_8X8_INTRA[63], 42);
        assert_eq!(DEFAULT_8X8_INTER[63], 35);
        // fall-back rule A: lists 1 and 2 copy list 0, list 4 copies list 3
        let spec = ScalingSpec {
            lists: vec![ListSpec::NotPresent; 8],
        };
        let l = resolve_lists(&spec, None);
        assert_eq!(l[1], DEFAULT_4X4_INTRA);
        assert_eq!(l[2], DEFAULT_4X4_INTRA);
        assert_eq!(l[4], DEFAULT_4X4_INTER);
        assert_eq!(l[7], DEFAULT_8X8_INTER);
    }

    #[test]
    fn jvt_matrices_are_signalled_in_the_pps() {
        let name = "high_cqm_jvt_176x144.h264";
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        let data = std::fs::read(p).expect("fixture");
        let nal = annexb_nals(&data)
            .into_iter()
            .find(|n| n[0] & 31 == 8)
            .expect("pps");
        let pps = Pps::parse(&unescape_rbsp(&nal[1..])).expect("pps");
        assert!(pps.scaling.is_some() && pps.transform_8x8_mode);
        let m = pps.matrices(&sps_of(name));
        assert_ne!(m, ScalingMatrices::flat());
        // the JVT default intra 4x4 matrix is the first list (zig-zag order, so raster[0] = 6)
        assert_eq!(m.w4[0][0], 6);
    }
}
