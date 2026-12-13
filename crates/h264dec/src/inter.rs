//! Inter prediction sample processes: luma quarter-sample / chroma eighth-sample interpolation
//! (8.4.2.2) and weighted sample prediction (8.4.2.3).

#[inline(always)]
fn clip1(v: i32) -> i32 {
    v.clamp(0, 255)
}

#[inline(always)]
fn tap6(a: i32, b: i32, c: i32, d: i32, e: i32, f: i32) -> i32 {
    a - 5 * b + 20 * c + 20 * d - 5 * e + f
}

/// Predicted luma block of `w` x `h` samples (w, h <= 16) into `out` (stride 16).
/// `(x, y)` is the integer sample position, `(fx, fy)` the quarter-sample fraction.
pub(crate) fn luma_mc(
    plane: &[u8],
    stride: usize,
    pw: i32,
    ph: i32,
    x: i32,
    y: i32,
    fx: usize,
    fy: usize,
    w: usize,
    h: usize,
    out: &mut [u8; 256],
) {
    // Window of (h + 5) x (w + 5) integer samples starting at (x - 2, y - 2).
    let mut win = [[0i32; 21]; 21];
    let inside = x - 2 >= 0 && y - 2 >= 0 && x + w as i32 + 3 <= pw && y + h as i32 + 3 <= ph;
    for j in 0..h + 5 {
        let yy = if inside {
            y - 2 + j as i32
        } else {
            (y - 2 + j as i32).clamp(0, ph - 1)
        } as usize;
        let row = &plane[yy * stride..yy * stride + pw as usize];
        if inside {
            let x0 = (x - 2) as usize;
            for i in 0..w + 5 {
                win[j][i] = row[x0 + i] as i32;
            }
        } else {
            for i in 0..w + 5 {
                let xx = (x - 2 + i as i32).clamp(0, pw - 1) as usize;
                win[j][i] = row[xx] as i32;
            }
        }
    }
    let g = |i: usize, j: usize| win[j + 2][i + 2];
    if fx == 0 && fy == 0 {
        for j in 0..h {
            for i in 0..w {
                out[j * 16 + i] = g(i, j) as u8;
            }
        }
        return;
    }
    // b1[r][i]: unscaled horizontal half sample between (i, r-2) and (i+1, r-2)
    let mut b1 = [[0i32; 16]; 21];
    if fx != 0 {
        for r in 0..h + 5 {
            for i in 0..w {
                let wr = &win[r];
                b1[r][i] = tap6(wr[i], wr[i + 1], wr[i + 2], wr[i + 3], wr[i + 4], wr[i + 5]);
            }
        }
    }
    // h1[j][i]: unscaled vertical half sample between (i, j) and (i, j+1); i in 0..=w
    let mut h1 = [[0i32; 17]; 16];
    if fy != 0 {
        for j in 0..h {
            for i in 0..=w {
                h1[j][i] = tap6(
                    win[j][i + 2],
                    win[j + 1][i + 2],
                    win[j + 2][i + 2],
                    win[j + 3][i + 2],
                    win[j + 4][i + 2],
                    win[j + 5][i + 2],
                );
            }
        }
    }
    let bq = |i: usize, j: usize| clip1((b1[j + 2][i] + 16) >> 5);
    let hq = |i: usize, j: usize| clip1((h1[j][i] + 16) >> 5);
    let jq = |i: usize, j: usize| {
        let v = tap6(
            b1[j][i],
            b1[j + 1][i],
            b1[j + 2][i],
            b1[j + 3][i],
            b1[j + 4][i],
            b1[j + 5][i],
        );
        clip1((v + 512) >> 10)
    };
    for j in 0..h {
        for i in 0..w {
            let v = match (fx, fy) {
                (1, 0) => (g(i, j) + bq(i, j) + 1) >> 1,
                (2, 0) => bq(i, j),
                (3, 0) => (g(i + 1, j) + bq(i, j) + 1) >> 1,
                (0, 1) => (g(i, j) + hq(i, j) + 1) >> 1,
                (0, 2) => hq(i, j),
                (0, 3) => (g(i, j + 1) + hq(i, j) + 1) >> 1,
                (2, 2) => jq(i, j),
                (2, 1) => (bq(i, j) + jq(i, j) + 1) >> 1,
                (2, 3) => (jq(i, j) + bq(i, j + 1) + 1) >> 1,
                (1, 2) => (hq(i, j) + jq(i, j) + 1) >> 1,
                (3, 2) => (jq(i, j) + hq(i + 1, j) + 1) >> 1,
                (1, 1) => (bq(i, j) + hq(i, j) + 1) >> 1,
                (3, 1) => (bq(i, j) + hq(i + 1, j) + 1) >> 1,
                (1, 3) => (hq(i, j) + bq(i, j + 1) + 1) >> 1,
                _ => (hq(i + 1, j) + bq(i, j + 1) + 1) >> 1,
            };
            out[j * 16 + i] = v as u8;
        }
    }
}

/// Predicted chroma block (w, h <= 8) into `out` (stride 8); `(fx, fy)` in eighths.
pub(crate) fn chroma_mc(
    plane: &[u8],
    stride: usize,
    pw: i32,
    ph: i32,
    x: i32,
    y: i32,
    fx: i32,
    fy: i32,
    w: usize,
    h: usize,
    out: &mut [u8; 64],
) {
    let px = |xx: i32, yy: i32| {
        plane[yy.clamp(0, ph - 1) as usize * stride + xx.clamp(0, pw - 1) as usize] as i32
    };
    for j in 0..h as i32 {
        for i in 0..w as i32 {
            let a = px(x + i, y + j);
            let b = px(x + i + 1, y + j);
            let c = px(x + i, y + j + 1);
            let d = px(x + i + 1, y + j + 1);
            let v = ((8 - fx) * (8 - fy) * a
                + fx * (8 - fy) * b
                + (8 - fx) * fy * c
                + fx * fy * d
                + 32)
                >> 6;
            out[j as usize * 8 + i as usize] = v as u8;
        }
    }
}

/// Explicit / implicit weighting parameters for one prediction (8.4.2.3).
#[derive(Clone, Copy)]
pub(crate) struct Weights {
    pub log_wd: u32,
    pub w0: i32,
    pub w1: i32,
    pub o0: i32,
    pub o1: i32,
}

/// Combine up to two predictions into `dst` (`dst_stride`), `w` x `h` samples; the predictions
/// have stride `pstride`. `weights` = `None` selects the default process.
pub(crate) fn combine(
    dst: &mut [u8],
    dst_stride: usize,
    p0: Option<&[u8]>,
    p1: Option<&[u8]>,
    pstride: usize,
    w: usize,
    h: usize,
    weights: Option<Weights>,
) {
    for j in 0..h {
        for i in 0..w {
            let k = j * pstride + i;
            let v = match (p0, p1, weights) {
                (Some(a), Some(b), None) => (a[k] as i32 + b[k] as i32 + 1) >> 1,
                (Some(a), None, None) | (None, Some(a), None) => a[k] as i32,
                (Some(a), Some(b), Some(wt)) => clip1(
                    ((a[k] as i32 * wt.w0 + b[k] as i32 * wt.w1 + (1 << wt.log_wd))
                        >> (wt.log_wd + 1))
                        + ((wt.o0 + wt.o1 + 1) >> 1),
                ),
                (Some(a), None, Some(wt)) => uni(a[k] as i32, wt.log_wd, wt.w0, wt.o0),
                (None, Some(b), Some(wt)) => uni(b[k] as i32, wt.log_wd, wt.w1, wt.o1),
                (None, None, _) => 0,
            };
            dst[j * dst_stride + i] = v as u8;
        }
    }
}

#[inline]
fn uni(p: i32, log_wd: u32, w: i32, o: i32) -> i32 {
    if log_wd >= 1 {
        clip1(((p * w + (1 << (log_wd - 1))) >> log_wd) + o)
    } else {
        clip1(p * w + o)
    }
}
