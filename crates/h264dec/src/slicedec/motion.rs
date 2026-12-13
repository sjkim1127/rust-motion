//! Motion vector prediction (8.4.1), direct prediction and motion compensation (8.4.2).

use super::SliceDecoder;
use crate::error::{ensure, Result};
use crate::inter::{chroma_mc, combine, luma_mc, Weights};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dir {
    None,
    Top,
    Bottom,
    Left,
    Right,
}

fn median(a: i16, b: i16, c: i16) -> i16 {
    a.max(b).min(a.min(b).max(c))
}

fn min_positive(x: i32, y: i32) -> i32 {
    if x >= 0 && y >= 0 {
        x.min(y)
    } else {
        x.max(y)
    }
}

impl SliceDecoder<'_> {
    pub(crate) fn set_ref(
        &mut self,
        list: usize,
        x8: usize,
        y8: usize,
        w8: usize,
        h8: usize,
        idx: i32,
    ) {
        let id = if idx >= 0 {
            self.refs[list].get(idx as usize).map_or(-1, |r| r.frame.id)
        } else {
            -1
        };
        let c = self.cur;
        for y in y8..y8 + h8 {
            for x in x8..x8 + w8 {
                self.frame.motion.ref_idx[c][list][y * 2 + x] = idx as i8;
                self.frame.motion.ref_pic[c][list][y * 2 + x] = id;
            }
        }
    }

    pub(crate) fn set_mv(
        &mut self,
        list: usize,
        x4: usize,
        y4: usize,
        w4: usize,
        h4: usize,
        mv: [i16; 2],
    ) {
        let c = self.cur;
        for y in y4..y4 + h4 {
            for x in x4..x4 + w4 {
                self.frame.motion.mv[c * 16 + y * 4 + x][list] = mv;
            }
        }
    }

    /// Motion data of the 4x4 block at absolute block coordinates; `None` when unavailable.
    fn nb_motion(&self, ax: i32, ay: i32, list: usize, done: u16) -> Option<(i32, [i16; 2])> {
        if ax < 0 || ay < 0 || ax >= self.mb_w as i32 * 4 || ay >= self.mb_h as i32 * 4 {
            return None;
        }
        let (ax, ay) = (ax as usize, ay as usize);
        let mb = (ay / 4) * self.mb_w + ax / 4;
        let blk = (ay % 4) * 4 + ax % 4;
        if mb == self.cur {
            if (done >> blk) & 1 == 0 {
                return None;
            }
        } else if self.pic.mbs[mb].slice != self.slice_idx {
            return None;
        } else if self.pic.mbs[mb].intra() {
            return Some((-1, [0, 0]));
        }
        let m = &self.frame.motion;
        let b8 = ((ay % 4) / 2) * 2 + (ax % 4) / 2;
        let r = m.ref_idx[mb][list][b8] as i32;
        if r < 0 {
            return Some((-1, [0, 0]));
        }
        Some((r, m.mv[mb * 16 + blk][list]))
    }

    /// Motion vector predictor for the partition at macroblock-relative 4x4 position (x4, y4).
    pub(crate) fn pred_mv(
        &self,
        list: usize,
        x4: i32,
        y4: i32,
        w4: i32,
        _h4: i32,
        ref_idx: i32,
        dir: Dir,
        done: u16,
    ) -> [i16; 2] {
        let (ox, oy) = (self.mb_x as i32 * 4 + x4, self.mb_y as i32 * 4 + y4);
        let a = self.nb_motion(ox - 1, oy, list, done);
        let b = self.nb_motion(ox, oy - 1, list, done);
        let c = self
            .nb_motion(ox + w4, oy - 1, list, done)
            .or_else(|| self.nb_motion(ox - 1, oy - 1, list, done));
        let r = |n: Option<(i32, [i16; 2])>| n.map_or(-1, |v| v.0);
        let mv = |n: Option<(i32, [i16; 2])>| n.map_or([0, 0], |v| v.1);
        match dir {
            Dir::Top if r(b) == ref_idx => return mv(b),
            Dir::Bottom if r(a) == ref_idx => return mv(a),
            Dir::Left if r(a) == ref_idx => return mv(a),
            Dir::Right if r(c) == ref_idx => return mv(c),
            _ => {}
        }
        let (mut b, mut c) = (b, c);
        if b.is_none() && c.is_none() && a.is_some() {
            b = a;
            c = a;
        }
        let (ra, rb, rc) = (r(a), r(b), r(c));
        let matches = (ra == ref_idx) as u8 + (rb == ref_idx) as u8 + (rc == ref_idx) as u8;
        if matches == 1 {
            if ra == ref_idx {
                return mv(a);
            }
            if rb == ref_idx {
                return mv(b);
            }
            return mv(c);
        }
        let (ma, mb, mc) = (mv(a), mv(b), mv(c));
        [median(ma[0], mb[0], mc[0]), median(ma[1], mb[1], mc[1])]
    }

    pub(crate) fn derive_p_skip(&mut self) -> Result<()> {
        ensure!(
            !self.refs[0].is_empty(),
            "P_Skip without a reference picture"
        );
        let (ox, oy) = (self.mb_x as i32 * 4, self.mb_y as i32 * 4);
        let a = self.nb_motion(ox - 1, oy, 0, 0);
        let b = self.nb_motion(ox, oy - 1, 0, 0);
        let zero = |n: Option<(i32, [i16; 2])>| n.is_some_and(|v| v.0 == 0 && v.1 == [0, 0]);
        let mv = if a.is_none() || b.is_none() || zero(a) || zero(b) {
            [0, 0]
        } else {
            self.pred_mv(0, 0, 0, 4, 4, 0, Dir::None, 0)
        };
        self.set_ref(0, 0, 0, 2, 2, 0);
        self.set_mv(0, 0, 0, 4, 4, mv);
        Ok(())
    }

    pub(crate) fn derive_direct_mb(&mut self) -> Result<()> {
        self.derive_direct(&[true; 4])
    }

    pub(crate) fn derive_direct_sub(&mut self, which: &[bool; 4]) -> Result<()> {
        self.derive_direct(which)
    }

    fn col_info(&self, cx: usize, cy: usize) -> Option<(i32, i32, [i16; 2])> {
        // (ref_idx, ref_pic id, mv) of the co-located block; None when intra
        let col = &self.refs[1][0].frame.motion;
        let mb = self.cur;
        if col.intra.get(mb).copied().unwrap_or(true) {
            return None;
        }
        let b8 = (cy / 2) * 2 + cx / 2;
        let l = if col.ref_idx[mb][0][b8] >= 0 { 0 } else { 1 };
        let r = col.ref_idx[mb][l][b8] as i32;
        if r < 0 {
            return None;
        }
        Some((r, col.ref_pic[mb][l][b8], col.mv[mb * 16 + cy * 4 + cx][l]))
    }

    fn derive_direct(&mut self, quads: &[bool; 4]) -> Result<()> {
        ensure!(
            !self.refs[1].is_empty() && !self.refs[0].is_empty(),
            "direct prediction without reference pictures"
        );
        let inference = self.sps.direct_8x8_inference;
        if self.hdr.direct_spatial_mv_pred {
            let (ox, oy) = (self.mb_x as i32 * 4, self.mb_y as i32 * 4);
            let mut refs = [-1i32; 2];
            for list in 0..2 {
                let a = self.nb_motion(ox - 1, oy, list, 0);
                let b = self.nb_motion(ox, oy - 1, list, 0);
                let c = self
                    .nb_motion(ox + 4, oy - 1, list, 0)
                    .or_else(|| self.nb_motion(ox - 1, oy - 1, list, 0));
                let r = |n: Option<(i32, [i16; 2])>| n.map_or(-1, |v| v.0);
                refs[list] = min_positive(r(a), min_positive(r(b), r(c)));
            }
            let zero_pred = refs[0] < 0 && refs[1] < 0;
            if zero_pred {
                refs = [0, 0];
            }
            let mut mvp = [[0i16; 2]; 2];
            if !zero_pred {
                for list in 0..2 {
                    if refs[list] >= 0 {
                        mvp[list] = self.pred_mv(list, 0, 0, 4, 4, refs[list], Dir::None, 0);
                    }
                }
            }
            for q in 0..4 {
                if !quads[q] {
                    continue;
                }
                let (qx, qy) = ((q & 1) * 2, (q >> 1) * 2);
                for list in 0..2 {
                    self.set_ref(list, q & 1, q >> 1, 1, 1, refs[list]);
                }
                let steps: &[(usize, usize)] = if inference {
                    &[(0, 0)]
                } else {
                    &[(0, 0), (1, 0), (0, 1), (1, 1)]
                };
                for &(dx, dy) in steps {
                    let (bx, by, bw) = if inference {
                        (qx, qy, 2)
                    } else {
                        (qx + dx, qy + dy, 1)
                    };
                    let col_zero = !zero_pred && !self.refs[1][0].long_term && {
                        let (cx, cy) = if inference {
                            ((q & 1) * 3, (q >> 1) * 3)
                        } else {
                            (bx, by)
                        };
                        self.col_info(cx, cy).is_some_and(|(r, _, mv)| {
                            r == 0 && (-1..=1).contains(&mv[0]) && (-1..=1).contains(&mv[1])
                        })
                    };
                    for list in 0..2 {
                        let mv = if refs[list] < 0 || zero_pred || (refs[list] == 0 && col_zero) {
                            [0, 0]
                        } else {
                            mvp[list]
                        };
                        self.set_mv(list, bx, by, bw, bw, mv);
                    }
                }
            }
        } else {
            // temporal direct
            for q in 0..4 {
                if !quads[q] {
                    continue;
                }
                let (qx, qy) = ((q & 1) * 2, (q >> 1) * 2);
                let steps: &[(usize, usize)] = if inference {
                    &[(0, 0)]
                } else {
                    &[(0, 0), (1, 0), (0, 1), (1, 1)]
                };
                let mut ref0 = 0i32;
                for &(dx, dy) in steps {
                    let (bx, by, bw) = if inference {
                        (qx, qy, 2)
                    } else {
                        (qx + dx, qy + dy, 1)
                    };
                    let (cx, cy) = if inference {
                        ((q & 1) * 3, (q >> 1) * 3)
                    } else {
                        (bx, by)
                    };
                    let (r0, mv_col) = match self.col_info(cx, cy) {
                        None => (0, [0i16; 2]),
                        Some((_, id, mv)) => {
                            let idx = self.refs[0]
                                .iter()
                                .position(|r| r.frame.id == id)
                                .unwrap_or(0);
                            (idx as i32, mv)
                        }
                    };
                    ref0 = r0;
                    let pic0 = &self.refs[0][r0 as usize];
                    let pic1 = &self.refs[1][0];
                    let td_raw = pic1.poc.saturating_sub(pic0.poc);
                    let (mv0, mv1) = if pic0.long_term || td_raw == 0 {
                        (mv_col, [0, 0])
                    } else {
                        let tb = self.cur_poc.saturating_sub(pic0.poc).clamp(-128, 127);
                        let td = td_raw.clamp(-128, 127);
                        let tx = (16384 + (td / 2).abs()) / td;
                        let dsf = ((tb * tx + 32) >> 6).clamp(-1024, 1023);
                        let m0 = [
                            ((dsf * mv_col[0] as i32 + 128) >> 8) as i16,
                            ((dsf * mv_col[1] as i32 + 128) >> 8) as i16,
                        ];
                        (
                            m0,
                            [m0[0].wrapping_sub(mv_col[0]), m0[1].wrapping_sub(mv_col[1])],
                        )
                    };
                    self.set_mv(0, bx, by, bw, bw, mv0);
                    self.set_mv(1, bx, by, bw, bw, mv1);
                    if !inference {
                        // ref index is per 8x8: later 4x4 blocks of the quadrant share it.
                        self.set_ref(0, q & 1, q >> 1, 1, 1, ref0);
                    }
                }
                self.set_ref(0, q & 1, q >> 1, 1, 1, ref0);
                self.set_ref(1, q & 1, q >> 1, 1, 1, 0);
            }
        }
        Ok(())
    }

    pub(crate) fn compute_implicit_weights(&mut self) {
        let n0 = self.refs[0].len();
        let n1 = self.refs[1].len();
        let mut t = vec![vec![(32, 32); n1]; n0];
        for i in 0..n0 {
            for j in 0..n1 {
                let (p0, p1) = (&self.refs[0][i], &self.refs[1][j]);
                let td_raw = p1.poc.saturating_sub(p0.poc);
                if td_raw == 0 || p0.long_term || p1.long_term {
                    continue;
                }
                let tb = self.cur_poc.saturating_sub(p0.poc).clamp(-128, 127);
                let td = td_raw.clamp(-128, 127);
                let tx = (16384 + (td / 2).abs()) / td;
                let dsf = ((tb * tx + 32) >> 6).clamp(-1024, 1023);
                let w1 = dsf >> 2;
                if !(-64..=128).contains(&w1) {
                    continue;
                }
                t[i][j] = (64 - w1, w1);
            }
        }
        self.implicit = t;
    }

    fn weights_for(&self, r0: i32, r1: i32) -> Option<[Weights; 3]> {
        if let Some(p) = &self.hdr.pred_weights {
            let pick = |list: usize, r: i32, comp: usize| -> (i32, i32) {
                if r < 0 {
                    return (0, 0);
                }
                let r = r as usize;
                if comp == 0 {
                    p.luma[list]
                        .get(r)
                        .copied()
                        .unwrap_or((1 << p.luma_log2_denom, 0))
                } else {
                    p.chroma[list]
                        .get(r)
                        .map_or((1 << p.chroma_log2_denom, 0), |c| c[comp - 1])
                }
            };
            let mk = |comp: usize| {
                let (w0, o0) = pick(0, r0, comp);
                let (w1, o1) = pick(1, r1, comp);
                Weights {
                    log_wd: if comp == 0 {
                        p.luma_log2_denom
                    } else {
                        p.chroma_log2_denom
                    },
                    w0,
                    w1,
                    o0,
                    o1,
                }
            };
            return Some([mk(0), mk(1), mk(2)]);
        }
        if self.is_b() && self.pps.weighted_bipred_idc == 2 && r0 >= 0 && r1 >= 0 {
            let (w0, w1) = self
                .implicit
                .get(r0 as usize)
                .and_then(|r| r.get(r1 as usize))
                .copied()
                .unwrap_or((32, 32));
            let w = Weights {
                log_wd: 5,
                w0,
                w1,
                o0: 0,
                o1: 0,
            };
            return Some([w, w, w]);
        }
        None
    }

    /// Inter prediction of one partition (4x4 units) from the stored motion data.
    pub(crate) fn mc_partition(&mut self, x4: usize, y4: usize, w4: usize, h4: usize) {
        let c = self.cur;
        let b8 = (y4 / 2) * 2 + x4 / 2;
        let ridx = [
            self.frame.motion.ref_idx[c][0][b8] as i32,
            self.frame.motion.ref_idx[c][1][b8] as i32,
        ];
        let mvs = [
            self.frame.motion.mv[c * 16 + y4 * 4 + x4][0],
            self.frame.motion.mv[c * 16 + y4 * 4 + x4][1],
        ];
        let refs = self.refs;
        let (w, h) = (w4 * 4, h4 * 4);
        let (pw, ph) = (self.mb_w as i32 * 16, self.mb_h as i32 * 16);
        let (cpw, cph) = (pw / 2, ph / 2);
        let stride = self.frame.stride();
        let cstride = self.frame.cstride();
        let mut pl = [[0u8; 256]; 2];
        let mut pc = [[[0u8; 64]; 2]; 2];
        let mut used = [false; 2];
        for list in 0..2 {
            if ridx[list] < 0 {
                continue;
            }
            let Some(rp) = refs[list].get(ridx[list] as usize) else {
                continue;
            };
            used[list] = true;
            let mv = mvs[list];
            let lx = (self.mb_x * 16 + x4 * 4) as i32 + (mv[0] as i32 >> 2);
            let ly = (self.mb_y * 16 + y4 * 4) as i32 + (mv[1] as i32 >> 2);
            luma_mc(
                &rp.frame.y,
                stride,
                pw,
                ph,
                lx,
                ly,
                (mv[0] & 3) as usize,
                (mv[1] & 3) as usize,
                w,
                h,
                &mut pl[list],
            );
            let cx = (self.mb_x * 8 + x4 * 2) as i32 + (mv[0] as i32 >> 3);
            let cy = (self.mb_y * 8 + y4 * 2) as i32 + (mv[1] as i32 >> 3);
            let (fx, fy) = ((mv[0] & 7) as i32, (mv[1] & 7) as i32);
            chroma_mc(
                &rp.frame.u,
                cstride,
                cpw,
                cph,
                cx,
                cy,
                fx,
                fy,
                w / 2,
                h / 2,
                &mut pc[list][0],
            );
            chroma_mc(
                &rp.frame.v,
                cstride,
                cpw,
                cph,
                cx,
                cy,
                fx,
                fy,
                w / 2,
                h / 2,
                &mut pc[list][1],
            );
        }
        let wts = self.weights_for(
            if used[0] { ridx[0] } else { -1 },
            if used[1] { ridx[1] } else { -1 },
        );
        let (x0, y0) = (self.mb_x * 16 + x4 * 4, self.mb_y * 16 + y4 * 4);
        let o = y0 * stride + x0;
        combine(
            &mut self.frame.y[o..],
            stride,
            used[0].then_some(&pl[0][..]),
            used[1].then_some(&pl[1][..]),
            16,
            w,
            h,
            wts.map(|t| t[0]),
        );
        let oc = (self.mb_y * 8 + y4 * 2) * cstride + self.mb_x * 8 + x4 * 2;
        combine(
            &mut self.frame.u[oc..],
            cstride,
            used[0].then_some(&pc[0][0][..]),
            used[1].then_some(&pc[1][0][..]),
            8,
            w / 2,
            h / 2,
            wts.map(|t| t[1]),
        );
        combine(
            &mut self.frame.v[oc..],
            cstride,
            used[0].then_some(&pc[0][1][..]),
            used[1].then_some(&pc[1][1][..]),
            8,
            w / 2,
            h / 2,
            wts.map(|t| t[2]),
        );
    }

    pub(crate) fn mc_direct_quadrant(&mut self, q: usize) {
        let (qx, qy) = ((q & 1) * 2, (q >> 1) * 2);
        let c = self.cur;
        let m = &self.frame.motion;
        let first = m.mv[c * 16 + qy * 4 + qx];
        let same = [(1, 0), (0, 1), (1, 1)]
            .iter()
            .all(|&(dx, dy)| m.mv[c * 16 + (qy + dy) * 4 + qx + dx] == first);
        if same {
            self.mc_partition(qx, qy, 2, 2);
        } else {
            for dy in 0..2 {
                for dx in 0..2 {
                    self.mc_partition(qx + dx, qy + dy, 1, 1);
                }
            }
        }
    }

    pub(crate) fn mc_direct_mb(&mut self) {
        for q in 0..4 {
            self.mc_direct_quadrant(q);
        }
    }
}
