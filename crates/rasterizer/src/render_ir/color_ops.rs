//! Colour filters that run as compute kernels on a composited layer.
//!
//! Filters that treat each colour channel on its own are baked into a
//! `(channel, alpha) -> value` table by running the CPU filter itself, so the GPU
//! result is identical. Filters that mix channels or depend on the pixel position
//! are encoded as a list of operations that the point-colour kernel evaluates.

use crate::scene::SceneFilter;
use crate::tiny_skia_backend::filters::{apply_filter, filter_adjustment};
use rust_motion_color::adjust::{Adjustment, ToneSpace};

/// Floats per point-colour operation: the kind, then its parameters.
pub(crate) const POINT_OP_STRIDE: usize = 16;
/// Entries of a channel table: every channel value at every alpha.
pub(crate) const CHANNEL_TABLE_LEN: usize = 256 * 256;

/// Which kernel a colour filter runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorClass {
    Table,
    Point,
}

/// The kernel for `filter`, or `None` if it is not a colour filter or its
/// parameters are ones the CPU reference rejects.
pub(crate) fn color_class(filter: &SceneFilter) -> Option<ColorClass> {
    let finite = |values: &[f32]| values.iter().all(|v| v.is_finite());
    let non_negative = |values: &[f32]| values.iter().all(|v| v.is_finite() && *v >= 0.0);
    let table = |valid: bool| valid.then_some(ColorClass::Table);
    let point = |valid: bool| valid.then_some(ColorClass::Point);
    match filter {
        SceneFilter::Brightness { amount } => table((0.0..=10.0).contains(amount)),
        SceneFilter::Contrast { factor } => table(non_negative(&[*factor])),
        SceneFilter::Invert { amount } => table((0.0..=1.0).contains(amount)),
        // The CPU reference validates these itself while the table is baked.
        SceneFilter::Curves { .. }
        | SceneFilter::Levels { .. }
        | SceneFilter::ColorBalance { .. } => Some(ColorClass::Table),
        SceneFilter::Adjustment(adjustment) => table(matches!(
            **adjustment,
            Adjustment::Invert
                | Adjustment::Posterize { .. }
                | Adjustment::BrightnessContrast { .. }
                | Adjustment::Exposure { .. }
                | Adjustment::ColorBalance { .. }
                | Adjustment::Levels {
                    space: ToneSpace::Rgb,
                    ..
                }
                | Adjustment::Curves {
                    space: ToneSpace::Rgb,
                    ..
                }
        )),
        SceneFilter::Grayscale { amount } => point((0.0..=1.0).contains(amount)),
        SceneFilter::Saturation { factor } => point(non_negative(&[*factor])),
        SceneFilter::HueRotate { degrees } => point(finite(&[*degrees])),
        SceneFilter::Tint { amount, .. } => point((0.0..=1.0).contains(amount)),
        SceneFilter::Duotone { .. } => point(true),
        SceneFilter::ColorGrading {
            contrast,
            saturation,
            gamma,
            ..
        } => point(non_negative(&[*contrast, *saturation]) && gamma.is_finite() && *gamma > 0.0),
        SceneFilter::Vignette {
            offset,
            darkness,
            roundness,
        } => point(finite(&[*offset, *darkness, *roundness])),
        SceneFilter::ColorKey {
            similarity,
            smoothness,
            spill_suppression,
            ..
        } => point(non_negative(&[*similarity, *smoothness]) && spill_suppression.is_finite()),
        _ => None,
    }
}

/// Run a chain of channel-independent filters on every premultiplied
/// `(channel, alpha)` pair. Entry `alpha * 256 + channel` packs the resulting
/// red, green and blue as `r + g * 256 + b * 65536`, which `f32` holds exactly.
/// Returns `None` if the CPU reference rejects a filter.
pub(crate) fn bake_channel_table(filters: &[SceneFilter]) -> Option<Vec<f32>> {
    let mut pixmap = tiny_skia::Pixmap::new(256, 256)?;
    for (index, pixel) in pixmap.data_mut().chunks_exact_mut(4).enumerate() {
        let alpha = (index / 256) as u8;
        // A premultiplied channel never exceeds its alpha.
        let channel = ((index % 256) as u8).min(alpha);
        pixel.copy_from_slice(&[channel, channel, channel, alpha]);
    }
    let security = crate::security::MediaSecurityPolicy::default();
    for filter in filters {
        match filter_adjustment(filter) {
            // `apply_filter` rebuilds an adjustment's lookup tables for every pixel;
            // applying it to all pixels at once gives the same values far sooner.
            Some(adjustment) => apply_adjustment_to_all(&mut pixmap, &adjustment),
            None => apply_filter(&mut pixmap, filter, &security).ok()?,
        }
    }
    Some(
        pixmap
            .data()
            .chunks_exact(4)
            .map(|p| (u32::from(p[0]) | u32::from(p[1]) << 8 | u32::from(p[2]) << 16) as f32)
            .collect(),
    )
}

/// The straight-colour arithmetic of the CPU reference's adjustment filters, on
/// every visible pixel in one call.
fn apply_adjustment_to_all(pixmap: &mut tiny_skia::Pixmap, adjustment: &Adjustment) {
    let straight = |pixel: &[u8]| {
        let alpha = f32::from(pixel[3]) / 255.0;
        let channel = |c: u8| (f32::from(c) / 255.0) / alpha;
        [channel(pixel[0]), channel(pixel[1]), channel(pixel[2]), 1.0]
    };
    let mut colors: Vec<[f32; 4]> = pixmap
        .data()
        .chunks_exact(4)
        .filter(|p| p[3] > 0)
        .map(straight)
        .collect();
    rust_motion_color::adjust::apply_to_rgba_slice(adjustment, &mut colors);
    let visible = pixmap.data_mut().chunks_exact_mut(4).filter(|p| p[3] > 0);
    for (pixel, color) in visible.zip(colors) {
        let alpha = f32::from(pixel[3]) / 255.0;
        for (channel, value) in pixel[..3].iter_mut().zip(color) {
            *channel = (value.clamp(0.0, 1.0) * alpha * 255.0 + 0.5) as u8;
        }
    }
}

/// Encode point-colour filters as `[count, operation * count]`.
pub(crate) fn encode_point_ops(filters: &[SceneFilter]) -> Vec<f32> {
    let bytes = |color: &[u8; 4]| color.map(f32::from);
    let mut params = vec![0.0];
    let mut count = 0_u32;
    for filter in filters {
        let mut op = [0.0_f32; POINT_OP_STRIDE];
        let values: Vec<f32> = match filter {
            SceneFilter::Grayscale { amount } => vec![1.0, *amount],
            SceneFilter::Saturation { factor } => vec![2.0, *factor],
            SceneFilter::HueRotate { degrees } => {
                let shift = (degrees % 360.0 + 360.0) % 360.0;
                if shift.abs() < 1e-4 {
                    continue;
                }
                vec![3.0, shift]
            }
            SceneFilter::Tint { color, amount } => {
                let [r, g, b, a] = bytes(color);
                vec![4.0, r, g, b, a / 255.0 * amount]
            }
            SceneFilter::Duotone { primary, secondary } => {
                let [pr, pg, pb, _] = bytes(primary);
                let [sr, sg, sb, _] = bytes(secondary);
                vec![5.0, pr, pg, pb, sr, sg, sb]
            }
            SceneFilter::ColorGrading {
                contrast,
                saturation,
                gamma,
                tint,
            } => {
                let [r, g, b, a] = tint.as_ref().map_or([0.0; 4], bytes);
                vec![6.0, *contrast, *saturation, 1.0 / gamma, r, g, b, a / 255.0]
            }
            SceneFilter::Vignette {
                offset,
                darkness,
                roundness,
            } => vec![
                7.0,
                offset.clamp(0.0, 2.0),
                darkness.clamp(0.0, 1.0),
                roundness.clamp(0.0, 1.0),
            ],
            SceneFilter::ColorKey {
                key_color,
                similarity,
                smoothness,
                spill_suppression,
            } => {
                let [r, g, b, _] = bytes(key_color);
                vec![
                    8.0,
                    r / 255.0,
                    g / 255.0,
                    b / 255.0,
                    *similarity,
                    *smoothness,
                    spill_suppression.clamp(0.0, 1.0),
                ]
            }
            _ => continue,
        };
        op[..values.len()].copy_from_slice(&values);
        params.extend_from_slice(&op);
        count += 1;
    }
    params[0] = count as f32;
    params
}
