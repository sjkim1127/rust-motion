//! 2048-point windowed MDCT (1024 coefficients) computed through a DCT-IV that is evaluated
//! with a 512-point complex FFT.

use std::f64::consts::PI;

pub(crate) const FRAME: usize = 1024;
const BLOCK: usize = 2 * FRAME;
const HALF: usize = FRAME / 2;

#[derive(Clone, Copy, Default)]
struct Complex {
    re: f64,
    im: f64,
}

impl Complex {
    fn mul(self, o: Complex) -> Complex {
        Complex {
            re: self.re * o.re - self.im * o.im,
            im: self.re * o.im + self.im * o.re,
        }
    }
}

pub(crate) struct Mdct {
    window: Vec<f64>,
    /// exp(-i*pi*(n + 1/8)/FRAME) for n in 0..HALF.
    twiddle: Vec<Complex>,
    /// exp(-2*pi*i*k/HALF) for k in 0..HALF/2.
    fft_roots: Vec<Complex>,
    bitrev: Vec<usize>,
}

impl Mdct {
    pub(crate) fn new() -> Self {
        let window = (0..BLOCK)
            .map(|n| (PI / BLOCK as f64 * (n as f64 + 0.5)).sin())
            .collect();
        let twiddle = (0..HALF)
            .map(|n| {
                let a = -PI * (n as f64 + 0.125) / FRAME as f64;
                Complex {
                    re: a.cos(),
                    im: a.sin(),
                }
            })
            .collect();
        let fft_roots = (0..HALF / 2)
            .map(|k| {
                let a = -2.0 * PI * k as f64 / HALF as f64;
                Complex {
                    re: a.cos(),
                    im: a.sin(),
                }
            })
            .collect();
        let bits = HALF.trailing_zeros();
        let bitrev = (0..HALF)
            .map(|i| i.reverse_bits() >> (usize::BITS - bits))
            .collect();
        Self {
            window,
            twiddle,
            fft_roots,
            bitrev,
        }
    }

    fn fft(&self, data: &mut [Complex]) {
        for i in 0..HALF {
            let j = self.bitrev[i];
            if j > i {
                data.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= HALF {
            let step = HALF / len;
            for start in (0..HALF).step_by(len) {
                for k in 0..len / 2 {
                    let w = self.fft_roots[k * step];
                    let a = data[start + k];
                    let b = data[start + k + len / 2].mul(w);
                    data[start + k] = Complex {
                        re: a.re + b.re,
                        im: a.im + b.im,
                    };
                    data[start + k + len / 2] = Complex {
                        re: a.re - b.re,
                        im: a.im - b.im,
                    };
                }
            }
            len *= 2;
        }
    }

    /// `X[k] = sum_n u[n] cos(pi/FRAME * (n + 1/2) * (k + 1/2))`.
    fn dct4(&self, u: &[f64], out: &mut [f64]) {
        let mut z = vec![Complex::default(); HALF];
        for n in 0..HALF {
            let c = Complex {
                re: u[2 * n],
                im: u[FRAME - 1 - 2 * n],
            };
            z[n] = c.mul(self.twiddle[n]);
        }
        self.fft(&mut z);
        for k in 0..HALF {
            let y = z[k].mul(self.twiddle[k]);
            out[2 * k] = y.re;
            out[FRAME - 1 - 2 * k] = -y.im;
        }
    }

    /// Windowed forward MDCT of one 2048-sample block into 1024 coefficients,
    /// `X[k] = sum_n w[n] x[n] cos(pi/FRAME * (n + 1/2 + FRAME/2) * (k + 1/2))`.
    pub(crate) fn forward(&self, block: &[f32], out: &mut [f64]) {
        debug_assert_eq!(block.len(), BLOCK);
        debug_assert_eq!(out.len(), FRAME);
        let x = |i: usize| f64::from(block[i]) * self.window[i];
        let mut u = vec![0.0f64; FRAME];
        for n in 0..HALF {
            u[n] = -x(3 * HALF - 1 - n) - x(3 * HALF + n);
            u[HALF + n] = x(n) - x(FRAME - 1 - n);
        }
        self.dct4(&u, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_dct4_matches_direct_mdct() {
        let mdct = Mdct::new();
        let block: Vec<f32> = (0..BLOCK)
            .map(|n| ((n * 7919) % 211) as f32 / 105.0 - 1.0)
            .collect();
        let mut fast = vec![0.0; FRAME];
        mdct.forward(&block, &mut fast);
        for k in [0usize, 1, 2, 17, 511, 512, 1000, 1023] {
            let mut direct = 0.0f64;
            for n in 0..BLOCK {
                direct += mdct.window[n]
                    * f64::from(block[n])
                    * (PI / FRAME as f64 * (n as f64 + 0.5 + HALF as f64) * (k as f64 + 0.5)).cos();
            }
            assert!(
                (direct - fast[k]).abs() < 1e-8 * direct.abs().max(1.0),
                "k={k}: direct={direct} fast={}",
                fast[k]
            );
        }
    }
}
