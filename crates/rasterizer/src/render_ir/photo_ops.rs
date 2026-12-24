//! Parameters of the Photoshop-style filters that run as `wgpu` compute kernels.
//!
//! The layout is `[kind, values...]`; `wgpu_backend::photo` evaluates it and mirrors
//! the formulas of `rust_motion_algo`, which measures everything against the canvas.

use rust_motion_algo::{
    FilterParams, PolarMode, RippleSize, SpherizeMode, UndefinedAreas, WaveType,
};

fn edge_code(undefined: UndefinedAreas) -> f32 {
    match undefined {
        UndefinedAreas::Transparent => 0.0,
        UndefinedAreas::Repeat => 1.0,
        UndefinedAreas::Wrap => 2.0,
    }
}

/// The kernel parameters for `params`, or `None` if the filter has no GPU kernel.
pub(crate) fn encode_photo_filter(params: &FilterParams) -> Option<Vec<f32>> {
    let finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
    let values = match *params {
        FilterParams::Desaturate => vec![1.0],
        FilterParams::Offset {
            horizontal,
            vertical,
            undefined,
        } => {
            // Larger shifts would not survive the conversion to `f32`.
            let limit = 1 << 20;
            if horizontal.unsigned_abs() > limit || vertical.unsigned_abs() > limit {
                return None;
            }
            vec![
                2.0,
                horizontal as f32,
                vertical as f32,
                edge_code(undefined),
            ]
        }
        FilterParams::Emboss {
            angle,
            height,
            amount,
        } if finite(&[angle, height, amount]) => {
            let (s, c) = angle.to_radians().sin_cos();
            let h = height.max(1.0);
            vec![3.0, (c * h).round(), (-s * h).round(), amount / 100.0]
        }
        FilterParams::FindEdges => vec![4.0],
        FilterParams::Twirl { angle } if angle.is_finite() => vec![5.0, angle.to_radians()],
        FilterParams::Pinch { amount } if amount.is_finite() => {
            vec![6.0, (amount / 100.0).clamp(-1.0, 1.0)]
        }
        FilterParams::Spherize { amount, mode } if amount.is_finite() => vec![
            7.0,
            (amount / 100.0).clamp(-1.0, 1.0),
            match mode {
                SpherizeMode::Normal => 0.0,
                SpherizeMode::HorizontalOnly => 1.0,
                SpherizeMode::VerticalOnly => 2.0,
            },
        ],
        FilterParams::Ripple { amount, size } if amount.is_finite() => {
            let length = match size {
                RippleSize::Small => 8.0,
                RippleSize::Medium => 16.0,
                RippleSize::Large => 32.0,
            };
            vec![8.0, amount / 100.0 * length / 8.0, length]
        }
        FilterParams::PolarCoordinates { mode } => vec![
            9.0,
            match mode {
                PolarMode::RectangularToPolar => 0.0,
                PolarMode::PolarToRectangular => 1.0,
            },
        ],
        FilterParams::Wave {
            generators,
            wavelength_min,
            wavelength_max,
            amplitude_min,
            amplitude_max,
            wave_type,
            undefined,
            seed,
        } if finite(&[wavelength_min, wavelength_max, amplitude_min, amplitude_max]) => {
            let count = generators.clamp(1, 64);
            let mut values = vec![
                10.0,
                count as f32,
                match wave_type {
                    WaveType::Sine => 0.0,
                    WaveType::Triangle => 1.0,
                    WaveType::Square => 2.0,
                },
                edge_code(undefined),
            ];
            let lerp = |a: f32, b: f32, t: f32| a + (b - a).max(0.0) * t;
            for i in 0..count {
                let random = |k: u32| hash01(i as i32, k as i32, 7, seed);
                values.extend([
                    lerp(wavelength_min, wavelength_max, random(1)).max(1.0),
                    lerp(amplitude_min, amplitude_max, random(2)),
                    random(3) * std::f32::consts::TAU,
                    random(4) * std::f32::consts::TAU,
                ]);
            }
            values
        }
        _ => return None,
    };
    Some(values)
}

/// The per-lattice-point random number of `rust_motion_algo`'s noise filters.
fn hash01(x: i32, y: i32, c: u32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343)
        ^ (y as u32).wrapping_mul(0xd816_3841)
        ^ c.wrapping_mul(0xcb1a_b31f)
        ^ seed.wrapping_mul(0x9e37_79b9);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^= h >> 16;
    (h >> 8) as f32 / (1_u32 << 24) as f32
}
