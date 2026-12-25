//! Color blending, opacity scaling, and custom PSD compositing.

use crate::scene::{BlendMode, Color};
use rayon::prelude::*;
use tiny_skia::{BlendMode as SkBlendMode, Pixmap};

pub(crate) fn apply_opacity(color: Color, opacity: f32) -> tiny_skia::Color {
    let a = (color.a as f32 * opacity.clamp(0.0, 1.0)) as u8;
    tiny_skia::Color::from_rgba8(color.r, color.g, color.b, a)
}

pub(crate) fn tiny_skia_blend_mode(mode: BlendMode) -> Option<SkBlendMode> {
    match mode {
        BlendMode::Normal | BlendMode::PassThrough => Some(SkBlendMode::SourceOver),
        BlendMode::Multiply => Some(SkBlendMode::Multiply),
        BlendMode::Screen => Some(SkBlendMode::Screen),
        BlendMode::Overlay => Some(SkBlendMode::Overlay),
        BlendMode::Darken => Some(SkBlendMode::Darken),
        BlendMode::Lighten => Some(SkBlendMode::Lighten),
        BlendMode::ColorDodge => Some(SkBlendMode::ColorDodge),
        BlendMode::ColorBurn => Some(SkBlendMode::ColorBurn),
        BlendMode::HardLight => Some(SkBlendMode::HardLight),
        BlendMode::SoftLight => Some(SkBlendMode::SoftLight),
        BlendMode::Difference => Some(SkBlendMode::Difference),
        BlendMode::Exclusion => Some(SkBlendMode::Exclusion),
        _ => None,
    }
}

pub(crate) fn composite_custom_psd_blend(
    backdrop: &mut Pixmap,
    source: &Pixmap,
    mode: rust_motion_color::BlendMode,
    opacity: f32,
    offset_x: i32,
    offset_y: i32,
) {
    if opacity <= 0.0 {
        return;
    }
    let bw = backdrop.width() as i32;
    let bh = backdrop.height() as i32;
    let sw = source.width() as i32;
    let sh = source.height() as i32;

    let x_min = offset_x.max(0);
    let y_min = offset_y.max(0);
    let x_max = (offset_x + sw).min(bw);
    let y_max = (offset_y + sh).min(bh);

    if x_min >= x_max || y_min >= y_max {
        return;
    }

    let b_data = backdrop.data_mut();
    let s_data = source.data();

    for y in y_min..y_max {
        let sy = y - offset_y;
        let b_row_start = (y as usize * bw as usize) * 4;
        let s_row_start = (sy as usize * sw as usize) * 4;
        for x in x_min..x_max {
            let sx = x - offset_x;
            let b_idx = b_row_start + x as usize * 4;
            let s_idx = s_row_start + sx as usize * 4;

            let sa = s_data[s_idx + 3] as f32 / 255.0;
            if sa <= 0.0 {
                continue;
            }
            let s_rgba = [
                (s_data[s_idx] as f32 / 255.0) / sa,
                (s_data[s_idx + 1] as f32 / 255.0) / sa,
                (s_data[s_idx + 2] as f32 / 255.0) / sa,
                sa,
            ];

            let ba = b_data[b_idx + 3] as f32 / 255.0;
            let b_rgba = if ba > 0.0 {
                [
                    (b_data[b_idx] as f32 / 255.0) / ba,
                    (b_data[b_idx + 1] as f32 / 255.0) / ba,
                    (b_data[b_idx + 2] as f32 / 255.0) / ba,
                    ba,
                ]
            } else {
                [0.0, 0.0, 0.0, 0.0]
            };

            let out_straight = rust_motion_color::blend::composite(mode, b_rgba, s_rgba, opacity);
            let oa = out_straight[3].clamp(0.0, 1.0);
            if oa <= 0.0 {
                b_data[b_idx] = 0;
                b_data[b_idx + 1] = 0;
                b_data[b_idx + 2] = 0;
                b_data[b_idx + 3] = 0;
            } else {
                b_data[b_idx] = (out_straight[0].clamp(0.0, 1.0) * oa * 255.0 + 0.5) as u8;
                b_data[b_idx + 1] = (out_straight[1].clamp(0.0, 1.0) * oa * 255.0 + 0.5) as u8;
                b_data[b_idx + 2] = (out_straight[2].clamp(0.0, 1.0) * oa * 255.0 + 0.5) as u8;
                b_data[b_idx + 3] = (oa * 255.0 + 0.5) as u8;
            }
        }
    }
}

/// Pixels handed to an adjustment at once. Its lookup tables are built once per
/// call, so this is large enough for that not to matter.
const ADJUSTMENT_BLOCK: usize = 1 << 14;

pub(crate) fn apply_adjustment_to_pixmap(
    pixmap: &mut Pixmap,
    adj: &rust_motion_color::adjust::Adjustment,
) {
    // Dithering depends on the position, and the pixels have always been
    // evaluated one at a time, each at the origin.
    let block = if is_dithered(adj) {
        1
    } else {
        ADJUSTMENT_BLOCK
    };
    pixmap
        .data_mut()
        .par_chunks_mut(block * 4)
        .for_each(|pixels| adjust_block(pixels, adj));
}

fn is_dithered(adj: &rust_motion_color::adjust::Adjustment) -> bool {
    use rust_motion_color::adjust::Adjustment;
    matches!(
        adj,
        Adjustment::GradientMap { dither: true, .. } | Adjustment::ColorLookup { dither: true, .. }
    )
}

/// Adjusts premultiplied RGBA pixels, leaving transparent ones alone.
fn adjust_block(pixels: &mut [u8], adj: &rust_motion_color::adjust::Adjustment) {
    let mut straight = rust_motion_color::adjust::Buffer::new((pixels.len() / 4) as i32, 1);
    let mut visible = false;
    for (pixel, straight) in pixels.chunks_exact(4).zip(&mut straight.px) {
        let a = pixel[3] as f32 / 255.0;
        if a > 0.0 {
            visible = true;
            *straight = [
                (pixel[0] as f32 / 255.0) / a,
                (pixel[1] as f32 / 255.0) / a,
                (pixel[2] as f32 / 255.0) / a,
                1.0,
            ];
        }
    }
    if !visible {
        return;
    }
    rust_motion_color::adjust::apply(adj, &mut straight);
    for (pixel, straight) in pixels.chunks_exact_mut(4).zip(&straight.px) {
        let a = pixel[3] as f32 / 255.0;
        if a <= 0.0 {
            continue;
        }
        for (channel, value) in pixel.iter_mut().zip(&straight[..3]) {
            *channel = (value.clamp(0.0, 1.0) * a * 255.0 + 0.5) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_motion_color::adjust::{
        apply_to_pixel, Adjustment, CurvePoint, HueRange, LevelsChannel, ToneSpace,
    };
    use std::sync::Arc;

    fn adjustments() -> Vec<Adjustment> {
        let curve = |points: &[(f32, f32)]| -> Vec<CurvePoint> {
            points
                .iter()
                .map(|&(input, output)| CurvePoint { input, output })
                .collect()
        };
        let levels = LevelsChannel {
            in_black: 0.1,
            in_white: 0.9,
            gamma: 1.3,
            out_black: 0.05,
            out_white: 0.95,
        };
        let mut ranges = HueRange::defaults();
        ranges[0].hue = 40.0;
        ranges[2].lightness = -30.0;
        let lut: Arc<Vec<f32>> =
            Arc::new((0..2 * 2 * 2 * 3).map(|i| (i % 7) as f32 / 6.0).collect());
        let mut list = vec![
            Adjustment::Invert,
            Adjustment::Threshold { level: 0.4 },
            Adjustment::Posterize { levels: 5 },
            Adjustment::Exposure {
                exposure: 0.6,
                offset: 0.02,
                gamma: 1.2,
            },
            Adjustment::Vibrance {
                vibrance: 40.0,
                saturation: -15.0,
            },
            Adjustment::ColorBalance {
                shadows: [10.0, -20.0, 30.0],
                midtones: [-15.0, 5.0, 25.0],
                highlights: [20.0, 0.0, -10.0],
                preserve_luminosity: true,
            },
            Adjustment::BlackWhite {
                weights: [40.0, 60.0, 40.0, 60.0, 20.0, 80.0],
                tint: Some([0.8, 0.7, 0.5]),
            },
            Adjustment::PhotoFilter {
                color: [0.9, 0.5, 0.1],
                density: 0.4,
                preserve_luminosity: true,
            },
            Adjustment::ChannelMixer {
                matrix: [
                    [0.7, 0.2, 0.1, 0.0],
                    [0.1, 0.8, 0.1, 0.02],
                    [0.0, 0.3, 0.7, -0.01],
                ],
                monochrome: false,
            },
            Adjustment::SelectiveColor {
                relative: true,
                adjustments: [[20.0, -10.0, 5.0, 15.0]; 9],
            },
            Adjustment::Levels {
                master: levels.clone(),
                per_channel: [levels.clone(), Default::default(), levels.clone()],
                space: ToneSpace::Rgb,
                black: Default::default(),
            },
        ];
        for legacy in [false, true] {
            list.push(Adjustment::BrightnessContrast {
                brightness: 25.0,
                contrast: -20.0,
                legacy,
            });
        }
        for space in [ToneSpace::Rgb, ToneSpace::Lab, ToneSpace::Cmyk] {
            list.push(Adjustment::Curves {
                master: curve(&[(0.0, 0.0), (0.3, 0.2), (0.7, 0.85), (1.0, 1.0)]),
                per_channel: [curve(&[(0.0, 0.1), (1.0, 0.9)]), Vec::new(), Vec::new()],
                space,
                black: Vec::new(),
                pencil: false,
            });
        }
        for colorize in [false, true] {
            list.push(Adjustment::HueSaturation {
                hue: 30.0,
                saturation: 20.0,
                lightness: -10.0,
                colorize,
                ranges: ranges.clone(),
            });
        }
        for dither in [false, true] {
            list.push(Adjustment::GradientMap {
                stops: vec![(0.0, [0.1, 0.0, 0.3]), (1.0, [1.0, 0.9, 0.6])],
                reverse: false,
                dither,
            });
            list.push(Adjustment::ColorLookup {
                name: "test".into(),
                lut: Some(Arc::clone(&lut)),
                size: 2,
                tetrahedral: true,
                dither,
            });
        }
        list
    }

    /// Adjusting a run of pixels at once must give what adjusting each pixel
    /// on its own gives.
    #[test]
    fn adjustments_match_the_per_pixel_evaluation() {
        let mut source = Pixmap::new(33, 17).unwrap();
        for (i, pixel) in source.data_mut().chunks_exact_mut(4).enumerate() {
            let alpha = [0, 255, 128, 37][i % 4];
            let channel = |step: usize| ((i * step % 256) * alpha / 255) as u8;
            pixel.copy_from_slice(&[channel(7), channel(13), channel(29), alpha as u8]);
        }
        for adj in adjustments() {
            let mut expected = source.clone();
            for pixel in expected.data_mut().chunks_exact_mut(4) {
                let a = pixel[3] as f32 / 255.0;
                if a <= 0.0 {
                    continue;
                }
                let straight = [0, 1, 2].map(|c| (pixel[c] as f32 / 255.0) / a);
                let out = apply_to_pixel(&adj, straight);
                for c in 0..3 {
                    pixel[c] = (out[c].clamp(0.0, 1.0) * a * 255.0 + 0.5) as u8;
                }
            }
            let mut actual = source.clone();
            apply_adjustment_to_pixmap(&mut actual, &adj);
            assert!(actual.data() == expected.data(), "{}", adj.label());
        }
    }
}
