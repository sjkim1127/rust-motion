//! Colour filters that run as compute kernels on a composited layer.
//!
//! Filters that treat each colour channel on its own are baked into a
//! `(channel, alpha) -> value` table by running the CPU filter itself, so the GPU
//! result is identical. Filters that mix channels or depend on the pixel position
//! are encoded as a list of operations that the point-colour kernel evaluates.

use super::photo_ops::{encode_photo_filter, matte_values};
use crate::scene::SceneFilter;
use crate::tiny_skia_backend::filters::{apply_filter, filter_adjustment};
use rust_motion_algo::FilterParams;
use rust_motion_color::adjust::{Adjustment, ToneSpace};

/// Floats per point-colour operation: the kind, then its parameters.
pub(crate) const POINT_OP_STRIDE: usize = 16;
/// Entries of a channel table: every channel value at every alpha.
pub(crate) const CHANNEL_TABLE_LEN: usize = 256 * 256;

/// Entries of one tone or output curve table, as `color.rs` and the CPU
/// reference build them.
const TONE_LUT_LEN: usize = 4096;

/// Largest Color Lookup table uploaded to the GPU, per axis.
const MAX_LOOKUP_SIZE: u32 = 129;

/// Which kernel a colour filter runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorClass {
    Table,
    Point,
    /// A Photoshop-style filter with its own pass (see `photo_ops`).
    Photo,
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
        SceneFilter::Adjustment(adjustment) => adjustment_class(adjustment),
        // Channel-independent, so the CPU filter can bake them.
        SceneFilter::PhotoFilter(params)
            if matches!(**params, FilterParams::Invert | FilterParams::Solarize) =>
        {
            Some(ColorClass::Table)
        }
        SceneFilter::PhotoFilter(_)
        | SceneFilter::Matte { .. }
        | SceneFilter::SurfaceBlur { .. }
        | SceneFilter::UnsharpMask { .. }
        | SceneFilter::HighPass { .. }
        | SceneFilter::SmartSharpen { .. } => photo_values(filter).map(|_| ColorClass::Photo),
        SceneFilter::Vibrance {
            vibrance,
            saturation,
        } => point(finite(&[*vibrance, *saturation])),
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

/// The values of the photo kernel for `filter`, or `None` if it does not run
/// there. The CPU reference runs the scene's blurs and sharpening filters as
/// the photo filters of the same name, so they are encoded as those.
pub(crate) fn photo_values(filter: &SceneFilter) -> Option<Vec<f32>> {
    let params = match *filter {
        SceneFilter::PhotoFilter(ref params) => return encode_photo_filter(params),
        SceneFilter::Matte { threshold, .. } => return matte_values(threshold),
        SceneFilter::SurfaceBlur { radius, threshold } if threshold >= 0.0 => {
            FilterParams::SurfaceBlur { radius, threshold }
        }
        SceneFilter::UnsharpMask {
            amount,
            radius,
            threshold,
        } => FilterParams::UnsharpMask {
            amount,
            radius,
            threshold,
        },
        // The CPU reference rejects other radii.
        SceneFilter::HighPass { radius } if radius > 0.0 => FilterParams::HighPass { radius },
        SceneFilter::SmartSharpen {
            amount,
            radius,
            reduce_noise,
        } => FilterParams::SmartSharpen {
            amount,
            radius,
            reduce_noise,
        },
        _ => return None,
    };
    encode_photo_filter(&params)
}

fn adjustment_class(adjustment: &Adjustment) -> Option<ColorClass> {
    match adjustment {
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
        } => Some(ColorClass::Table),
        Adjustment::ColorLookup { size, .. } => {
            (*size <= MAX_LOOKUP_SIZE).then_some(ColorClass::Point)
        }
        Adjustment::HueSaturation { .. }
        | Adjustment::Vibrance { .. }
        | Adjustment::ChannelMixer { .. }
        | Adjustment::PhotoFilter { .. }
        | Adjustment::BlackWhite { .. }
        | Adjustment::Threshold { .. }
        | Adjustment::GradientMap { .. }
        | Adjustment::SelectiveColor { .. }
        | Adjustment::Unsupported { .. } => Some(ColorClass::Point),
        // Levels and Curves in CMYK or Lab convert each pixel first; the kernel
        // does so itself, for CMYK from the grids of the active profile.
        Adjustment::Levels { space, .. } | Adjustment::Curves { space, .. } => {
            (*space != ToneSpace::Cmyk || cmyk_tables().is_some()).then_some(ColorClass::Point)
        }
    }
}

/// The two CMYK transforms as `cmyk_tone` of the point kernel reads them: each
/// as `[nodes per axis, outputs, has curves, node values]`, the nodes, then the
/// output curves. `None` if a transform has no grid of that shape.
fn cmyk_tables() -> Option<Vec<f32>> {
    rust_motion_color::convert::with_cmyk_tables(|from_rgb, to_rgb| {
        let mut data = Vec::new();
        for (tables, inputs, outputs) in [(from_rgb, 3, 4), (to_rgb, 4, 3)] {
            let grid = tables.grid;
            let nodes = *grid.grid.first()?;
            if grid.inputs != inputs
                || grid.outputs != outputs
                || nodes < 2
                || grid.grid.iter().any(|&n| n != nodes)
            {
                return None;
            }
            let curves = tables.output_curves.unwrap_or_default();
            if curves.iter().any(|curve| curve.len() != TONE_LUT_LEN) {
                return None;
            }
            data.extend([
                nodes as f32,
                outputs as f32,
                f32::from(u8::from(!curves.is_empty())),
                grid.data.len() as f32,
            ]);
            data.extend_from_slice(&grid.data);
            data.extend(curves.iter().flatten());
        }
        Some(data)
    })?
}

/// One point-colour operation and the variable-length data it reads.
#[derive(Default)]
struct PointOp {
    /// The kind, then its parameters.
    values: Vec<f32>,
    data: Vec<f32>,
}

impl PointOp {
    fn new(values: Vec<f32>) -> Option<Self> {
        Some(Self {
            values,
            data: Vec::new(),
        })
    }
}

/// The offset the CPU reference adds when it dithers one pixel at a time, which
/// puts every pixel at the origin of the Bayer matrix.
fn dither_offset(dither: bool) -> f32 {
    if dither {
        rust_motion_color::adjust::bayer4(0, 0) / 255.0
    } else {
        0.0
    }
}

/// `None` for an adjustment that leaves every pixel as it is.
fn adjustment_op(adjustment: &Adjustment) -> Option<PointOp> {
    use rust_motion_color::adjust::{hue_range_tables, lut3d_len, photo_filter_matrix, tone_luts};
    let flag = |b: bool| f32::from(u8::from(b));
    match adjustment {
        Adjustment::Threshold { level } => PointOp::new(vec![9.0, (level * 255.0).round()]),
        Adjustment::ChannelMixer { matrix, monochrome } => {
            let mut values = vec![10.0, flag(*monochrome)];
            values.extend(matrix.iter().flatten());
            PointOp::new(values)
        }
        Adjustment::PhotoFilter {
            color,
            density,
            preserve_luminosity,
        } => {
            let matrix = photo_filter_matrix(*color, *density, false);
            let mut values = vec![11.0, flag(*preserve_luminosity)];
            values.extend(matrix.iter().flatten());
            PointOp::new(values)
        }
        Adjustment::BlackWhite { weights, tint } => {
            let mut values = vec![12.0, flag(tint.is_some())];
            values.extend(weights);
            values.extend(tint.unwrap_or_default());
            PointOp::new(values)
        }
        Adjustment::SelectiveColor {
            relative,
            adjustments,
        } => Some(PointOp {
            values: vec![13.0, flag(*relative)],
            data: adjustments.iter().flatten().copied().collect(),
        }),
        Adjustment::GradientMap {
            stops,
            reverse,
            dither,
        } => Some(PointOp {
            values: vec![
                14.0,
                flag(*reverse),
                dither_offset(*dither),
                stops.len() as f32,
            ],
            data: stops
                .iter()
                .flat_map(|(at, c)| [*at, c[0], c[1], c[2]])
                .collect(),
        }),
        Adjustment::ColorLookup {
            lut: Some(table),
            size,
            tetrahedral,
            dither,
            ..
        } => {
            let len = lut3d_len(*size).filter(|len| table.len() >= *len)?;
            Some(PointOp {
                values: vec![
                    15.0,
                    *size as f32,
                    flag(*tetrahedral),
                    dither_offset(*dither),
                ],
                data: table[..len].to_vec(),
            })
        }
        Adjustment::HueSaturation {
            hue,
            saturation,
            lightness,
            colorize,
            ranges,
        } => {
            let tables = !*colorize && ranges.iter().any(|r| !r.is_neutral());
            Some(PointOp {
                values: vec![
                    16.0,
                    *hue,
                    *saturation,
                    *lightness,
                    flag(*colorize),
                    flag(tables),
                ],
                data: if tables {
                    hue_range_tables(ranges).concat()
                } else {
                    Vec::new()
                },
            })
        }
        Adjustment::Vibrance {
            vibrance,
            saturation,
        } => PointOp::new(vec![17.0, vibrance / 100.0, saturation / 100.0]),
        Adjustment::Levels { space, .. } | Adjustment::Curves { space, .. } => {
            let luts = tone_luts(adjustment);
            let (kind, data) = match space {
                ToneSpace::Lab => (18.0, luts[..3].concat()),
                ToneSpace::Cmyk => (19.0, [luts.concat(), cmyk_tables()?].concat()),
                // Baked into a channel table instead.
                ToneSpace::Rgb => return None,
            };
            Some(PointOp {
                values: vec![kind],
                data,
            })
        }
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

/// Encode point-colour filters as `[count, operation * count, data...]`. The last
/// value of an operation is the index of its data.
pub(crate) fn encode_point_ops(filters: &[SceneFilter]) -> Vec<f32> {
    let ops: Vec<PointOp> = filters.iter().filter_map(point_op).collect();
    let mut data_offset = 1 + ops.len() * POINT_OP_STRIDE;
    let mut params = vec![ops.len() as f32];
    for op in &ops {
        let mut values = [0.0_f32; POINT_OP_STRIDE];
        values[..op.values.len()].copy_from_slice(&op.values);
        values[POINT_OP_STRIDE - 1] = data_offset as f32;
        data_offset += op.data.len();
        params.extend_from_slice(&values);
    }
    for op in &ops {
        params.extend_from_slice(&op.data);
    }
    params
}

fn point_op(filter: &SceneFilter) -> Option<PointOp> {
    let bytes = |color: &[u8; 4]| color.map(f32::from);
    PointOp::new(match filter {
        SceneFilter::Grayscale { amount } => vec![1.0, *amount],
        SceneFilter::Saturation { factor } => vec![2.0, *factor],
        SceneFilter::HueRotate { degrees } => {
            let shift = (degrees % 360.0 + 360.0) % 360.0;
            if shift.abs() < 1e-4 {
                return None;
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
        SceneFilter::Vibrance {
            vibrance,
            saturation,
        } => vec![17.0, vibrance / 100.0, saturation / 100.0],
        SceneFilter::Adjustment(adjustment) => return adjustment_op(adjustment),
        _ => return None,
    })
}
