//! In-loop deblocking filter (8.7) for progressive frames.

use crate::frame::{Frame, Motion, PicState};
use rust_motion_h264enc::tables::{chroma_qp, ALPHA, BETA, TC0};

fn mv_diff(a: [i16; 2], b: [i16; 2]) -> bool {
    (a[0] as i32 - b[0] as i32).abs() >= 4 || (a[1] as i32 - b[1] as i32).abs() >= 4
}

/// bS of 0 / 1 for two inter 4x4 blocks (no coefficients, same slice type semantics).
fn motion_bs(m: &Motion, pmb: usize, pblk: usize, qmb: usize, qblk: usize) -> u8 {
    let b8 = |blk: usize| (blk / 8) * 2 + (blk % 4) / 2;
    let (pb8, qb8) = (b8(pblk), b8(qblk));
    let pr = [m.ref_pic[pmb][0][pb8], m.ref_pic[pmb][1][pb8]];
    let qr = [m.ref_pic[qmb][0][qb8], m.ref_pic[qmb][1][qb8]];
    let pv = [m.mv[pmb * 16 + pblk][0], m.mv[pmb * 16 + pblk][1]];
    let qv = [m.mv[qmb * 16 + qblk][0], m.mv[qmb * 16 + qblk][1]];
    let np = (pr[0] >= 0) as u8 + (pr[1] >= 0) as u8;
    let nq = (qr[0] >= 0) as u8 + (qr[1] >= 0) as u8;
    if np != nq {
        return 1;
    }
    if np == 1 {
        let (pi, qi) = (
            if pr[0] >= 0 { 0 } else { 1 },
            if qr[0] >= 0 { 0 } else { 1 },
        );
        if pr[pi] != qr[qi] {
            return 1;
        }
        return mv_diff(pv[pi], qv[qi]) as u8;
    }
    if np == 0 {
        return 0;
    }
    if !((pr[0] == qr[0] && pr[1] == qr[1]) || (pr[0] == qr[1] && pr[1] == qr[0])) {
        return 1;
    }
    if pr[0] != pr[1] {
        if pr[0] == qr[0] {
            (mv_diff(pv[0], qv[0]) || mv_diff(pv[1], qv[1])) as u8
        } else {
            (mv_diff(pv[0], qv[1]) || mv_diff(pv[1], qv[0])) as u8
        }
    } else {
        ((mv_diff(pv[0], qv[0]) || mv_diff(pv[1], qv[1]))
            && (mv_diff(pv[0], qv[1]) || mv_diff(pv[1], qv[0]))) as u8
    }
}

#[inline]
fn px(p: &[u8], i: isize) -> i32 {
    p[i as usize] as i32
}

/// Filter one line across an edge. `q0` is the index of the first sample after the edge, `step`
/// the distance between samples across the edge.
fn filter_line(
    p: &mut [u8],
    q0: usize,
    step: isize,
    bs: u8,
    alpha: i32,
    beta: i32,
    tc0: i32,
    chroma: bool,
) {
    let q0i = q0 as isize;
    let (p0, p1) = (px(p, q0i - step), px(p, q0i - 2 * step));
    let (q0v, q1) = (px(p, q0i), px(p, q0i + step));
    if (p0 - q0v).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0v).abs() >= beta {
        return;
    }
    if chroma {
        if bs < 4 {
            let tc = tc0 + 1;
            let delta = ((((q0v - p0) << 2) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
            p[(q0i - step) as usize] = (p0 + delta).clamp(0, 255) as u8;
            p[q0] = (q0v - delta).clamp(0, 255) as u8;
        } else {
            p[(q0i - step) as usize] = ((2 * p1 + p0 + q1 + 2) >> 2) as u8;
            p[q0] = ((2 * q1 + q0v + p1 + 2) >> 2) as u8;
        }
        return;
    }
    let (p2, q2) = (px(p, q0i - 3 * step), px(p, q0i + 2 * step));
    let ap = (p2 - p0).abs();
    let aq = (q2 - q0v).abs();
    if bs < 4 {
        let tc = tc0 + (ap < beta) as i32 + (aq < beta) as i32;
        let delta = ((((q0v - p0) << 2) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
        p[(q0i - step) as usize] = (p0 + delta).clamp(0, 255) as u8;
        p[q0] = (q0v - delta).clamp(0, 255) as u8;
        if ap < beta {
            let d = ((p2 + ((p0 + q0v + 1) >> 1) - (p1 << 1)) >> 1).clamp(-tc0, tc0);
            p[(q0i - 2 * step) as usize] = (p1 + d).clamp(0, 255) as u8;
        }
        if aq < beta {
            let d = ((q2 + ((p0 + q0v + 1) >> 1) - (q1 << 1)) >> 1).clamp(-tc0, tc0);
            p[(q0i + step) as usize] = (q1 + d).clamp(0, 255) as u8;
        }
    } else {
        let small = (p0 - q0v).abs() < ((alpha >> 2) + 2);
        if ap < beta && small {
            let p3 = px(p, q0i - 4 * step);
            p[(q0i - step) as usize] = ((p2 + 2 * p1 + 2 * p0 + 2 * q0v + q1 + 4) >> 3) as u8;
            p[(q0i - 2 * step) as usize] = ((p2 + p1 + p0 + q0v + 2) >> 2) as u8;
            p[(q0i - 3 * step) as usize] = ((2 * p3 + 3 * p2 + p1 + p0 + q0v + 4) >> 3) as u8;
        } else {
            p[(q0i - step) as usize] = ((2 * p1 + p0 + q1 + 2) >> 2) as u8;
        }
        if aq < beta && small {
            let q3 = px(p, q0i + 3 * step);
            p[q0] = ((p1 + 2 * p0 + 2 * q0v + 2 * q1 + q2 + 4) >> 3) as u8;
            p[(q0i + step) as usize] = ((p0 + q0v + q1 + q2 + 2) >> 2) as u8;
            p[(q0i + 2 * step) as usize] = ((2 * q3 + 3 * q2 + q1 + q0v + p0 + 4) >> 3) as u8;
        } else {
            p[q0] = ((2 * q1 + q0v + p1 + 2) >> 2) as u8;
        }
    }
}

pub(crate) fn deblock_picture(frame: &mut Frame, pic: &PicState) {
    for mby in 0..pic.mb_h {
        for mbx in 0..pic.mb_w {
            filter_mb(frame, pic, mbx, mby);
        }
    }
}

fn filter_mb(frame: &mut Frame, pic: &PicState, mbx: usize, mby: usize) {
    let mb = mby * pic.mb_w + mbx;
    let info = pic.mbs[mb];
    if info.slice < 0 {
        return;
    }
    let sl = pic.slices[info.slice as usize];
    if sl.disable_deblocking_filter_idc == 1 {
        return;
    }
    let neighbour = |m: usize| -> bool {
        let n = &pic.mbs[m];
        n.slice >= 0 && (sl.disable_deblocking_filter_idc != 2 || n.slice == info.slice)
    };
    let left = (mbx > 0 && neighbour(mb - 1)).then(|| mb - 1);
    let top = (mby > 0 && neighbour(mb - pic.mb_w)).then(|| mb - pic.mb_w);
    let t8 = info.t8x8;
    let mut bs_v = [[0u8; 4]; 4];
    let mut bs_h = [[0u8; 4]; 4];
    for e in 0..4 {
        for s in 0..4 {
            for vertical in [true, false] {
                if e > 0 && t8 && e % 2 == 1 {
                    continue;
                }
                let (pmb, pblk, qblk) = if vertical {
                    if e == 0 {
                        match left {
                            Some(l) => (l, s * 4 + 3, s * 4),
                            None => continue,
                        }
                    } else {
                        (mb, s * 4 + e - 1, s * 4 + e)
                    }
                } else if e == 0 {
                    match top {
                        Some(t) => (t, 12 + s, s),
                        None => continue,
                    }
                } else {
                    (mb, (e - 1) * 4 + s, e * 4 + s)
                };
                let pinfo = &pic.mbs[pmb];
                let bs = if info.intra() || pinfo.intra() {
                    if e == 0 {
                        4
                    } else {
                        3
                    }
                } else if (pinfo.nzmask >> pblk) & 1 != 0 || (info.nzmask >> qblk) & 1 != 0 {
                    2
                } else {
                    motion_bs(&frame.motion, pmb, pblk, mb, qblk)
                };
                if vertical {
                    bs_v[e][s] = bs;
                } else {
                    bs_h[e][s] = bs;
                }
            }
        }
    }
    let stride = frame.stride();
    let cstride = frame.cstride();
    let qp_of = |m: usize| pic.mbs[m].qp as i32;
    // luma
    for vertical in [true, false] {
        let bs_tab = if vertical { &bs_v } else { &bs_h };
        for e in 0..4 {
            if bs_tab[e].iter().all(|&b| b == 0) {
                continue;
            }
            let pmb = if e == 0 {
                if vertical {
                    left.unwrap_or(mb)
                } else {
                    top.unwrap_or(mb)
                }
            } else {
                mb
            };
            let qpav = (qp_of(pmb) + qp_of(mb) + 1) >> 1;
            let ia = (qpav + sl.alpha_offset).clamp(0, 51) as usize;
            let ib = (qpav + sl.beta_offset).clamp(0, 51) as usize;
            let (alpha, beta) = (ALPHA[ia] as i32, BETA[ib] as i32);
            if alpha == 0 || beta == 0 {
                continue;
            }
            for pos in 0..16 {
                let bs = bs_tab[e][pos / 4];
                if bs == 0 {
                    continue;
                }
                let tc0 = if bs < 4 {
                    TC0[ia][bs as usize - 1] as i32
                } else {
                    0
                };
                let (q0, step) = if vertical {
                    ((mby * 16 + pos) * stride + mbx * 16 + e * 4, 1isize)
                } else {
                    (
                        (mby * 16 + e * 4) * stride + mbx * 16 + pos,
                        stride as isize,
                    )
                };
                filter_line(&mut frame.y, q0, step, bs, alpha, beta, tc0, false);
            }
        }
    }
    // chroma
    for comp in 0..2 {
        let off = sl.chroma_qp_offset[comp];
        let cqp = |m: usize| chroma_qp((qp_of(m) + off).clamp(0, 51)) as i32;
        for vertical in [true, false] {
            let bs_tab = if vertical { &bs_v } else { &bs_h };
            for ce in 0..2 {
                let e = ce * 2;
                if bs_tab[e].iter().all(|&b| b == 0) {
                    continue;
                }
                let pmb = if e == 0 {
                    if vertical {
                        left.unwrap_or(mb)
                    } else {
                        top.unwrap_or(mb)
                    }
                } else {
                    mb
                };
                let qpav = (cqp(pmb) + cqp(mb) + 1) >> 1;
                let ia = (qpav + sl.alpha_offset).clamp(0, 51) as usize;
                let ib = (qpav + sl.beta_offset).clamp(0, 51) as usize;
                let (alpha, beta) = (ALPHA[ia] as i32, BETA[ib] as i32);
                if alpha == 0 || beta == 0 {
                    continue;
                }
                for pos in 0..8 {
                    let bs = bs_tab[e][pos / 2];
                    if bs == 0 {
                        continue;
                    }
                    let tc0 = if bs < 4 {
                        TC0[ia][bs as usize - 1] as i32
                    } else {
                        0
                    };
                    let (q0, step) = if vertical {
                        ((mby * 8 + pos) * cstride + mbx * 8 + ce * 4, 1isize)
                    } else {
                        (
                            (mby * 8 + ce * 4) * cstride + mbx * 8 + pos,
                            cstride as isize,
                        )
                    };
                    let plane = if comp == 0 {
                        &mut frame.u
                    } else {
                        &mut frame.v
                    };
                    filter_line(plane, q0, step, bs, alpha, beta, tc0, true);
                }
            }
        }
    }
}
