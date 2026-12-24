//! Parameters of the Photoshop-style filters that run as `wgpu` compute kernels.
//!
//! The layout is `[kind, values...]`; `wgpu_backend::photo` evaluates it and mirrors
//! the formulas of `rust_motion_algo`, which measures everything against the canvas.

use rust_motion_algo::{
    blur_weights, gauss_box_weights, lens_blur_spans, motion_blur_taps, shape_blur_spans,
    BlurQuality, BlurShape, DepthSource, DiffuseMode, Distribution, ExtrudeType, FieldPin,
    FilterParams, HsbModel, Image, IrisPin, LensType, Light, LightKind, MezzotintType, PolarMode,
    Preserve, RadialMethod, RadialQuality, RippleSize, SmartBlurMode, SpherizeMode, TextureChannel,
    TileFill, UndefinedAreas, WaveType, WindMethod, ZigZagStyle,
};

fn edge_code(undefined: UndefinedAreas) -> f32 {
    match undefined {
        UndefinedAreas::Transparent => 0.0,
        UndefinedAreas::Repeat => 1.0,
        UndefinedAreas::Wrap => 2.0,
    }
}

/// The kind of the two-pass blurs, whose values are
/// `[kind, reach, weights..., sums of the preceding weights...]`.
pub(crate) const SEPARABLE_BLUR_KIND: f32 = 24.0;

/// The kind of Mosaic, a two-pass average over cells: `[kind, cell]`.
pub(crate) const MOSAIC_KIND: f32 = 25.0;

/// The kind of Minimum and Maximum: `[kind, is_maximum, reach, half widths...]`.
pub(crate) const MORPHOLOGY_KIND: f32 = 26.0;

/// The kind of High Pass, Unsharp Mask and Smart Sharpen: the values of a
/// blur, then `[mode, amount, parameter]`.
pub(crate) const SHARPEN_KIND: f32 = 28.0;

/// The kind of Median, Dust & Scratches and Surface Blur:
/// `[kind, mode, reach, tolerance, half widths...]`, then the table of Dust &
/// Scratches.
pub(crate) const HISTOGRAM_KIND: f32 = 29.0;

/// The kind of Facet: `[kind, 0, i / 255 for every byte i]`.
const FACET_KIND: f32 = 40.0;

/// The kind of Color Halftone: `[kind, 0, cell, tap offset, largest radius,
/// (sin, cos) of the three screen angles]`.
const HALFTONE_KIND: f32 = 41.0;

/// The kind of Shape Blur, a two-pass convolution (`shape_blur.wgsl`):
/// `[kind, span count, sample count, (dy, first dx, last dx)...]`.
pub(crate) const SHAPE_BLUR_KIND: f32 = 42.0;

/// Facet compares variances of nearly flat windows, where one rounding
/// decides, so the kernel repeats the CPU's `f32` arithmetic. The zero is read
/// at run time to keep the shader compiler from fusing those operations.
fn facet() -> Vec<f32> {
    let mut values = vec![FACET_KIND, 0.0];
    values.extend((0..=255u8).map(|i| f32::from(i) / 255.0));
    values
}

fn color_halftone(max_radius: f32, angles: [f32; 4]) -> Option<Vec<f32>> {
    let radius = max_radius.max(1.0);
    // Cells beyond any texture would lose integer precision in `f32`.
    if !(radius <= MAX_BLUR_REACH as f32 && angles.iter().all(|a| a.is_finite())) {
        return None;
    }
    let cell = radius * std::f32::consts::SQRT_2;
    let mut values = vec![HALFTONE_KIND, 0.0, cell, cell * 0.25, radius];
    for angle in angles.iter().take(3) {
        let (s, c) = angle.to_radians().sin_cos();
        values.extend([s, c]);
    }
    Some(values)
}

fn shape_blur(radius: f32, shape: BlurShape) -> Vec<f32> {
    let spans = shape_blur_spans(radius, shape);
    let samples: i64 = spans.iter().map(|&(_, a, b)| i64::from(b - a) + 1).sum();
    let mut values = vec![SHAPE_BLUR_KIND, spans.len() as f32, samples as f32];
    values.extend(
        spans
            .into_iter()
            .flat_map(|(dy, a, b)| [dy as f32, a as f32, b as f32]),
    );
    values
}

/// The kind of the variable blurs (`variable.wgsl`): `[kind, settings length,
/// settings...]`, then the blur of each level in the layout of a separable
/// blur. The settings are `[shape, largest sigma, pin count, pins...]`.
pub(crate) const VARIABLE_BLUR_KIND: f32 = 43.0;

/// The kind that leaves the layer as it is: `[kind]`.
const COPY_KIND: f32 = 44.0;

/// The blur levels above the sharp one, at sigmas that halve down from the
/// largest.
pub(crate) const VARIABLE_BLUR_LEVELS: usize = 6;

/// The sigma of a blur amount, as `rust_motion_algo` takes it.
fn sigma_of(blur: f32) -> f32 {
    blur.clamp(0.0, 500.0) * 0.6
}

fn variable_blur(shape: f32, largest: f32, count: usize, pins: &[f32]) -> Option<Vec<f32>> {
    if !largest.is_finite() || pins.iter().any(|v| !v.is_finite()) {
        return None;
    }
    if largest < 0.3 || count == 0 {
        return Some(vec![COPY_KIND]);
    }
    let settings = 3 + pins.len();
    let mut values = vec![VARIABLE_BLUR_KIND, settings as f32];
    values.extend([shape, largest, count as f32]);
    values.extend_from_slice(pins);
    for level in (0..VARIABLE_BLUR_LEVELS).rev() {
        let weights = gauss_box_weights(largest / (1u32 << level) as f32);
        values.extend([SEPARABLE_BLUR_KIND, (weights.len() / 2) as f32]);
        values.extend_from_slice(&weights);
        let mut sum = 0.0f64;
        values.push(0.0);
        values.extend(weights.iter().map(|&w| {
            sum += f64::from(w);
            sum as f32
        }));
    }
    Some(values)
}

fn tilt_shift(
    blur: f32,
    centre: (f32, f32),
    angle: f32,
    focus: f32,
    transition: f32,
) -> Option<Vec<f32>> {
    let (s, c) = angle.to_radians().sin_cos();
    let start = focus.max(0.0);
    variable_blur(
        0.0,
        sigma_of(blur).max(0.0),
        1,
        &[
            centre.0,
            centre.1,
            s,
            c,
            start,
            start + transition.max(1e-3),
        ],
    )
}

fn iris_blur(pins: &[IrisPin]) -> Option<Vec<f32>> {
    let largest = pins.iter().map(|p| sigma_of(p.blur)).fold(0.0, f32::max);
    let values: Vec<f32> = pins
        .iter()
        .flat_map(|p| {
            let angle = if p.angle.is_finite() { p.angle } else { 0.0 };
            let (s, c) = angle.to_radians().sin_cos();
            [
                p.x,
                p.y,
                p.radius_x.max(1e-3),
                p.radius_y.max(1e-3),
                s,
                c,
                2.0 + p.roundness.clamp(0.0, 100.0) / 100.0 * 6.0,
                p.feather.clamp(0.0, 0.999),
                sigma_of(p.blur),
            ]
        })
        .collect();
    variable_blur(1.0, largest, pins.len(), &values)
}

fn field_blur(pins: &[FieldPin]) -> Option<Vec<f32>> {
    let largest = pins.iter().map(|p| sigma_of(p.blur)).fold(0.0, f32::max);
    let values: Vec<f32> = pins
        .iter()
        .flat_map(|p| [p.x, p.y, sigma_of(p.blur)])
        .collect();
    variable_blur(2.0, largest, pins.len(), &values)
}

/// The kind of Relight (`relight.wgsl`): `[kind, softness, light direction x,
/// y, z, light colour r, g, b, ambient, intensity]`.
pub(crate) const RELIGHT_KIND: f32 = 45.0;

#[allow(clippy::too_many_arguments)]
fn relight(
    angle: f32,
    elevation: f32,
    intensity: f32,
    ambient: f32,
    warmth: f32,
    softness: f32,
) -> Option<Vec<f32>> {
    if !intensity.is_finite() || intensity == 0.0 {
        return Some(vec![COPY_KIND]);
    }
    if !(angle.is_finite() && elevation.is_finite() && warmth.is_finite() && softness.is_finite()) {
        return None;
    }
    let (s, c) = angle.to_radians().sin_cos();
    let up = elevation.clamp(0.0, 90.0).to_radians();
    let direction = [c * up.cos(), -s * up.cos(), up.sin()];
    let length = direction.iter().map(|v| v * v).sum::<f32>().sqrt();
    let direction = if length >= 1e-9 {
        direction.map(|v| v / length)
    } else {
        [0.0, 0.0, 1.0]
    };
    let warmth = warmth.clamp(-100.0, 100.0) / 100.0;
    let colour = if warmth >= 0.0 {
        [
            1.0 + 0.15 * warmth,
            1.0 - 0.05 * warmth,
            1.0 - 0.25 * warmth,
        ]
    } else {
        let cool = -warmth;
        [1.0 - 0.20 * cool, 1.0 - 0.10 * cool, 1.0 + 0.15 * cool]
    };
    let ambient = if ambient.is_finite() { ambient } else { 0.0 };
    let mut values = vec![RELIGHT_KIND, softness];
    values.extend(direction);
    values.extend(colour);
    values.push(ambient.clamp(0.0, 100.0) / 100.0);
    values.push(intensity.clamp(0.0, 100.0) / 100.0);
    Some(values)
}

/// What `relight.wgsl` reads for a `width` × `height` canvas, on which the blur
/// of the shading and the distance between height samples depend: `[reach,
/// weights..., step, settings...]`.
pub(crate) fn relight_values(values: &[f32], width: u32, height: u32) -> Vec<f32> {
    let softness = values.get(1).copied().unwrap_or(1.0);
    let side = width.min(height).max(1) as f32;
    // As `rust_motion_algo` sizes them.
    let sigma = ((softness.clamp(1.0, 100.0) / 100.0) * 0.08 * side).clamp(2.0, 96.0);
    let step = sigma.round().clamp(1.0, 32.0);
    let weights = gauss_box_weights(sigma);
    let mut all = vec![(weights.len() / 2) as f32];
    all.extend(weights);
    all.push(step);
    all.extend(values.iter().skip(2));
    all
}

/// The kind of Reduce Noise (`reduce_noise.wgsl`): `[kind, luminance blend,
/// luminance regulariser, luminance radius, colour blend, colour regulariser,
/// colour radius, sharpening, deblock]`.
pub(crate) const REDUCE_NOISE_KIND: f32 = 46.0;

/// How far Reduce Noise reads beyond a pixel, as `rust_motion_algo` pads it.
pub(crate) const REDUCE_NOISE_REACH: u32 = 34;

fn reduce_noise(
    strength: f32,
    preserve: f32,
    colour: f32,
    sharpen: f32,
    jpeg: bool,
) -> Option<Vec<f32>> {
    if ![strength, preserve, colour, sharpen]
        .iter()
        .all(|v| v.is_finite())
    {
        return None;
    }
    let blend = strength.clamp(0.0, 10.0) / 10.0;
    let col = colour.clamp(0.0, 100.0) / 100.0;
    let sh = sharpen.clamp(0.0, 100.0) / 100.0;
    if blend <= 0.0 && col <= 0.0 && sh <= 0.0 && !jpeg {
        return Some(vec![COPY_KIND]);
    }
    let keep = preserve.clamp(0.0, 100.0) / 100.0;
    let radius = (1.0 + strength.clamp(0.0, 10.0) * 0.4).round().min(5.0);
    Some(vec![
        REDUCE_NOISE_KIND,
        blend,
        (0.004 + 0.05 * blend).powi(2) * (1.05 - keep),
        radius,
        col,
        (0.01 + 0.05 * col).powi(2),
        (1.0 + col * 8.0).round().min(9.0),
        sh,
        f32::from(u8::from(jpeg)),
    ])
}

/// The kind of Crystallize (`crystallize.wgsl`): `[kind, cell, seed halves]`.
pub(crate) const CRYSTALLIZE_KIND: f32 = 47.0;

fn crystallize(cell_size: f32, seed: u32) -> Option<Vec<f32>> {
    let cell = cell_size.max(2.0);
    if cell > MAX_BLUR_REACH as f32 {
        return None;
    }
    let mut values = vec![CRYSTALLIZE_KIND, cell];
    values.extend(seed_halves(seed));
    Some(values)
}

/// What `crystallize.wgsl` reads for a `width` × `height` canvas: `[0, cell,
/// seed halves, columns, rows, cell of every column of pixels, cell of every
/// row]`, and the number of cells whose sums it needs.
pub(crate) fn crystallize_values(values: &[f32], width: u32, height: u32) -> (Vec<f32>, u32) {
    let cell = values.get(1).copied().unwrap_or(2.0);
    // The cell a pixel's centre lies in, divided as the CPU divides.
    let home = |x: u32| ((x as f32 + 0.5) / cell).floor();
    let columns = (width as f32 / cell).floor();
    let rows = (height as f32 / cell).floor();
    // The zero is read at run time to keep the shader compiler from fusing
    // the CPU's `f32` operations.
    let mut all = vec![0.0, cell];
    all.extend(values.iter().skip(2).take(2));
    all.extend([columns, rows]);
    all.extend((0..width).map(home));
    all.extend((0..height).map(home));
    let cells = 4 * (columns as u32 + 3 + rows as u32 + 3);
    (all, cells)
}

/// The kind of Extrude (`extrude.wgsl`): `[kind, cell, reach, depth, flags,
/// seed halves]`, with the flags of pyramids (1), heights from brightness (2),
/// solid front faces (4) and masked incomplete blocks (8).
pub(crate) const EXTRUDE_KIND: f32 = 48.0;

#[allow(clippy::too_many_arguments)]
fn extrude(
    kind: ExtrudeType,
    size: f32,
    depth: f32,
    level_based: bool,
    solid_front: bool,
    mask_incomplete: bool,
    seed: u32,
) -> Vec<f32> {
    let flags = u32::from(kind == ExtrudeType::Pyramids)
        + 2 * u32::from(level_based)
        + 4 * u32::from(solid_front)
        + 8 * u32::from(mask_incomplete);
    let mut values = vec![
        EXTRUDE_KIND,
        size.clamp(2.0, 255.0).round(),
        depth.clamp(0.0, 255.0) * 0.25,
        depth.clamp(1.0, 255.0),
        flags as f32,
    ];
    values.extend(seed_halves(seed));
    values
}

/// What `extrude.wgsl` reads for a `width` × `height` canvas: the parameters,
/// half the diagonal, `0` and every byte as the `f32` the CPU reads it as.
pub(crate) fn extrude_values(values: &[f32], width: u32, height: u32) -> Vec<f32> {
    let mut all = values.to_vec();
    let half_diagonal = ((width as f32).hypot(height as f32) / 2.0).max(1.0);
    // The zero is read at run time to keep the shader compiler from fusing
    // the CPU's `f32` operations.
    all.extend([half_diagonal, 0.0]);
    all.extend((0..=255_u8).map(|byte| f32::from(byte) / 255.0));
    all
}

/// The kind of Lens Blur (`lens_blur.wgsl`): `[kind, flags, focal distance,
/// highlight boost, threshold, noise amount, seed halves]`, then for each of
/// the nine radius levels the first of its spans, their number and their sample
/// count, then every span as `(dy, first dx, last dx)`. The flags are depth
/// from transparency (1), inverted depth (2), Gaussian noise (4) and
/// monochromatic noise (8).
pub(crate) const LENS_BLUR_KIND: f32 = 49.0;

fn lens_blur(params: &FilterParams) -> Option<Vec<f32>> {
    let FilterParams::LensBlur {
        radius,
        blades,
        curvature,
        rotation,
        depth,
        focal_distance,
        invert_depth,
        brightness,
        threshold,
        noise,
        distribution,
        monochromatic,
        seed,
        ref depth_map,
    } = *params
    else {
        return None;
    };
    // A depth map is an image of its own, which only the CPU filter reads.
    if depth_map.is_some() && depth == DepthSource::LayerMask {
        return None;
    }
    if [radius, curvature, rotation, focal_distance]
        .iter()
        .chain([&brightness, &threshold, &noise])
        .any(|v| !v.is_finite())
    {
        return None;
    }
    let flags = u32::from(depth == DepthSource::Transparency)
        + 2 * u32::from(invert_depth)
        + 4 * u32::from(distribution == Distribution::Gaussian)
        + 8 * u32::from(monochromatic);
    let mut values = vec![
        LENS_BLUR_KIND,
        flags as f32,
        focal_distance.clamp(0.0, 255.0) / 255.0,
        brightness.clamp(0.0, 100.0) / 100.0 * 4.0,
        threshold.clamp(0.0, 255.0) / 255.0,
        noise.clamp(0.0, 100.0) / 100.0 * 0.25,
    ];
    values.extend(seed_halves(seed));
    let levels = lens_blur_spans(radius, blades, curvature, rotation);
    let mut first = values.len() + 3 * levels.len();
    for spans in &levels {
        let samples: i64 = spans.iter().map(|&(_, a, b)| i64::from(b - a) + 1).sum();
        values.extend([first as f32, spans.len() as f32, samples as f32]);
        first += 3 * spans.len();
    }
    values.extend(
        levels
            .into_iter()
            .flatten()
            .flat_map(|(dy, a, b)| [dy as f32, a as f32, b as f32]),
    );
    Some(values)
}

/// The kind of Oil Paint (`oil_paint.wgsl`): `[kind, clean sigma, tensor
/// sigma, step length, steps, lighting, light x, y, z, half x, y, z, bristle
/// height, shine, highlight of a flat, halo, tile, 0]`.
pub(crate) const OIL_PAINT_KIND: f32 = 50.0;

/// How far Oil Paint reads beyond a pixel at its widest, as
/// `rust_motion_algo` pads it.
pub(crate) const OIL_PAINT_REACH: u32 = 56;

/// The side of the tiles that `rust_motion_algo` filters one by one.
const TILE: f32 = 256.0;

#[allow(clippy::too_many_arguments)]
fn oil_paint(
    stylization: f32,
    cleanliness: f32,
    scale: f32,
    bristle_detail: f32,
    lighting: bool,
    angle: f32,
    shine: f32,
) -> Option<Vec<f32>> {
    if ![
        stylization,
        cleanliness,
        scale,
        bristle_detail,
        angle,
        shine,
    ]
    .iter()
    .all(|v| v.is_finite())
    {
        return None;
    }
    let length = 1.5 + stylization.clamp(0.1, 10.0) * 2.0;
    let step = (length / 10.0).max(1.0);
    let (sin, cos) = angle.to_radians().sin_cos();
    let elevation = 45f32.to_radians();
    let light = [
        cos * elevation.cos(),
        -sin * elevation.cos(),
        elevation.sin(),
    ];
    let towards = [light[0], light[1], light[2] + 1.0];
    let size = towards.iter().map(|v| v * v).sum::<f32>().sqrt();
    let half = towards.map(|v| v / size);
    let mut values = vec![
        OIL_PAINT_KIND,
        cleanliness.clamp(0.0, 10.0) * 0.25,
        0.8 + scale.clamp(0.1, 10.0) * 0.6,
        step,
        (length / step).ceil(),
        f32::from(u8::from(lighting)),
    ];
    values.extend(light);
    values.extend(half);
    values.extend([
        bristle_detail.clamp(0.0, 10.0) / 10.0,
        shine.clamp(0.0, 10.0) / 10.0,
        half[2].powf(40.0),
    ]);
    // The CPU walks the strokes in the coordinates of the window it reads for
    // each tile, on which the rounding of the positions depends.
    let tensor = 0.8 + scale.clamp(0.1, 10.0) * 0.6;
    let reach = length + 3.0 * tensor + 3.0 * 2.5 + 4.0;
    // The zero is read at run time to keep the shader compiler from fusing
    // the CPU's `f32` operations.
    values.extend([reach.ceil() + 1.0, TILE, 0.0]);
    Some(values)
}

/// The kind of the scene's Matte filter (`matte.wgsl`): `[kind, threshold
/// distance]`.
pub(crate) const MATTE_KIND: f32 = 51.0;

/// What `matte.wgsl` reads for a matte of `threshold`.
pub(crate) fn matte_values(threshold: f32) -> Option<Vec<f32>> {
    threshold
        .is_finite()
        .then(|| vec![MATTE_KIND, threshold.clamp(0.0, 1.0) * 150.0])
}

/// The widest histogram window; Photoshop's dialogs stop at 500.
const MAX_WINDOW_REACH: f32 = 1000.0;

fn sharpen(params: &FilterParams, mode: f32, amount: f32, extra: f32) -> Option<Vec<f32>> {
    if !amount.is_finite() || !extra.is_finite() {
        return None;
    }
    let mut values = separable_blur(params)?;
    values[0] = SHARPEN_KIND;
    values.extend([mode, amount, extra]);
    Some(values)
}

/// A window of `2 * reach + 1` rows, each `2 * half_width(dy) + 1` wide.
fn histogram(mode: f32, radius: f32, tolerance: f32, disc: bool) -> Option<Vec<f32>> {
    let reach = radius.max(0.0).round();
    if !(radius.is_finite() && reach <= MAX_WINDOW_REACH) {
        return None;
    }
    let r = reach as u32;
    let mut values = vec![HISTOGRAM_KIND, mode, reach, tolerance];
    values.extend((0..=r).map(|dy| {
        if disc {
            // The widest `dx` with `dx² + dy² <= r² + r`.
            (r * r + r - dy * dy).isqrt() as f32
        } else {
            reach
        }
    }));
    Some(values)
}

/// Median, replacing only pixels further than `threshold` levels from it.
fn dust_and_scratches(radius: f32, threshold: f32) -> Option<Vec<f32>> {
    if !threshold.is_finite() {
        return None;
    }
    let mut values = histogram(2.0, radius, 0.0, true)?;
    let limit = threshold / 255.0;
    for own in 0..256u32 {
        // Compared as `rust_motion_algo` compares them, rounding included.
        let near = |median: &u32| (own as f32 / 255.0 - *median as f32 / 255.0).abs() <= limit;
        let lowest = (0..256).find(near);
        let highest = (0..256).rev().find(near);
        // An empty range when no level is near enough.
        values.push(lowest.map_or(256.0, |m| m as f32));
        values.push(highest.map_or(-1.0, |m| m as f32));
    }
    Some(values)
}

/// The rows and columns of Minimum or Maximum. Rows and widths beyond
/// [`MAX_BLUR_REACH`] lie outside any texture, so they are left out.
fn morphology(radius: f32, preserve: Preserve, maximum: bool) -> Option<Vec<f32>> {
    if !radius.is_finite() {
        return None;
    }
    let radius = radius.max(0.0);
    let limit = MAX_BLUR_REACH as f32;
    let reach = match preserve {
        Preserve::Squareness => radius.round(),
        Preserve::Roundness => radius.floor(),
    }
    .min(limit);
    let mut values = vec![MORPHOLOGY_KIND, f32::from(u8::from(maximum)), reach];
    values.extend((0..=reach as u32).map(|dy| {
        match preserve {
            Preserve::Squareness => reach,
            // As `rust_motion_algo` measures the disc.
            Preserve::Roundness => ((radius * radius - (dy * dy) as f32).max(0.0).sqrt() + 1e-4)
                .floor()
                .min(limit),
        }
    }));
    Some(values)
}

/// The widest blur the kernel takes: twice the largest texture side.
const MAX_BLUR_REACH: usize = 32_768;

fn separable_blur(params: &FilterParams) -> Option<Vec<f32>> {
    let weights = blur_weights(params, MAX_BLUR_REACH)?;
    let reach = weights.len() / 2;
    let mut values = Vec::with_capacity(2 * weights.len() + 3);
    values.extend([SEPARABLE_BLUR_KIND, reach as f32]);
    values.extend_from_slice(&weights);
    let mut sum = 0.0f64;
    values.push(0.0);
    values.extend(weights.iter().map(|&w| {
        sum += f64::from(w);
        sum as f32
    }));
    Some(values)
}

/// A seed as two values that `f32` holds exactly.
fn seed_halves(seed: u32) -> [f32; 2] {
    [(seed & 0xffff) as f32, (seed >> 16) as f32]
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
        FilterParams::Facet => facet(),
        FilterParams::OilPaint {
            stylization,
            cleanliness,
            scale,
            bristle_detail,
            lighting,
            angle,
            shine,
        } => oil_paint(
            stylization,
            cleanliness,
            scale,
            bristle_detail,
            lighting,
            angle,
            shine,
        )?,
        ref lens @ FilterParams::LensBlur { .. } => lens_blur(lens)?,
        FilterParams::Extrude {
            kind,
            size,
            depth,
            level_based,
            solid_front,
            mask_incomplete,
            seed,
        } => extrude(
            kind,
            size,
            depth,
            level_based,
            solid_front,
            mask_incomplete,
            seed,
        ),
        FilterParams::Crystallize { cell_size, seed } => crystallize(cell_size, seed)?,
        FilterParams::ReduceNoise {
            strength,
            preserve_details,
            reduce_color_noise,
            sharpen_details,
            remove_jpeg_artifact,
        } => reduce_noise(
            strength,
            preserve_details,
            reduce_color_noise,
            sharpen_details,
            remove_jpeg_artifact,
        )?,
        FilterParams::Relight {
            angle,
            elevation,
            intensity,
            ambient,
            warmth,
            softness,
        } => relight(angle, elevation, intensity, ambient, warmth, softness)?,
        FilterParams::TiltShift {
            blur,
            center_x,
            center_y,
            angle,
            focus,
            transition,
        } => tilt_shift(blur, (center_x, center_y), angle, focus, transition)?,
        FilterParams::IrisBlur { ref pins } => iris_blur(pins)?,
        FilterParams::FieldBlur { ref pins } => field_blur(pins)?,
        FilterParams::ColorHalftone { max_radius, angles } => color_halftone(max_radius, angles)?,
        FilterParams::ShapeBlur { radius, shape } => shape_blur(radius, shape),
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
        FilterParams::Fragment => vec![11.0],
        FilterParams::DeInterlace {
            eliminate_even,
            interpolate,
        } => vec![
            12.0,
            f32::from(u8::from(eliminate_even)),
            f32::from(u8::from(interpolate)),
        ],
        FilterParams::NtscColors => vec![13.0],
        FilterParams::HsbHsl { input, output } => {
            let model = |m: HsbModel| match m {
                HsbModel::Rgb => 0.0,
                HsbModel::Hsb => 1.0,
                HsbModel::Hsl => 2.0,
            };
            vec![14.0, model(input), model(output)]
        }
        FilterParams::ColorToAlpha {
            color: [r, g, b, _],
            transparency_threshold,
            opacity_threshold,
        } if finite(&[r, g, b, transparency_threshold, opacity_threshold]) => {
            vec![15.0, r, g, b, transparency_threshold, opacity_threshold]
        }
        FilterParams::Custom {
            ref kernel,
            scale,
            offset,
        } if finite(kernel) && finite(&[scale, offset]) => {
            let mut values = vec![16.0, if scale == 0.0 { 1.0 } else { scale }, offset / 255.0];
            values.extend((0..25).map(|i| kernel.get(i).copied().unwrap_or(0.0)));
            values
        }
        FilterParams::Shear {
            ref points,
            undefined,
        } if points.iter().all(|p| finite(p)) => {
            // Sorted and merged as `rust_motion_algo` does before reading the curve.
            let mut curve: Vec<[f32; 2]> = points
                .iter()
                .map(|p| [p[0].clamp(0.0, 1.0), p[1].clamp(-1.0, 1.0)])
                .collect();
            curve.sort_by(|a, b| a[0].total_cmp(&b[0]));
            curve.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-6);
            let mut values = vec![17.0, edge_code(undefined), curve.len() as f32];
            values.extend(curve.into_iter().flatten());
            values
        }
        FilterParams::ZigZag {
            amount,
            ridges,
            style,
        } if finite(&[amount, ridges]) => vec![
            18.0,
            (amount / 100.0).clamp(-1.0, 1.0),
            ridges.clamp(0.0, 20.0).max(0.5),
            match style {
                ZigZagStyle::OutFromCenter => 0.0,
                ZigZagStyle::AroundCenter => 1.0,
                ZigZagStyle::PondRipples => 2.0,
            },
        ],
        FilterParams::AddNoise {
            amount,
            distribution,
            monochromatic,
            seed,
        } if amount.is_finite() => {
            let mut values = vec![
                19.0,
                amount.max(0.0) / 100.0 * 0.5,
                f32::from(u8::from(distribution == Distribution::Gaussian)),
                f32::from(u8::from(monochromatic)),
            ];
            values.extend(seed_halves(seed));
            values
        }
        FilterParams::Mezzotint { kind, seed } => {
            let kind = match kind {
                MezzotintType::FineDots => 0.0,
                MezzotintType::MediumDots => 1.0,
                MezzotintType::GrainyDots => 2.0,
                MezzotintType::CoarseDots => 3.0,
                MezzotintType::ShortLines => 4.0,
                MezzotintType::MediumLines => 5.0,
                MezzotintType::LongLines => 6.0,
                MezzotintType::ShortStrokes => 7.0,
                MezzotintType::MediumStrokes => 8.0,
                MezzotintType::LongStrokes => 9.0,
            };
            let mut values = vec![20.0, kind];
            values.extend(seed_halves(seed));
            values
        }
        FilterParams::Diffuse { mode, seed } => {
            let mode = match mode {
                DiffuseMode::Normal => 0.0,
                DiffuseMode::DarkenOnly => 1.0,
                DiffuseMode::LightenOnly => 2.0,
                DiffuseMode::Anisotropic => 3.0,
            };
            let mut values = vec![21.0, mode];
            values.extend(seed_halves(seed));
            values
        }
        FilterParams::TraceContour { level, upper } if level.is_finite() => {
            vec![22.0, level.clamp(0.0, 255.0), f32::from(u8::from(upper))]
        }
        FilterParams::Pointillize {
            cell_size,
            seed,
            background,
        } if finite(&background) && cell_size.is_finite() => {
            let mut values = vec![23.0, cell_size.max(2.0)];
            values.extend(seed_halves(seed));
            values.extend(background);
            values
        }
        FilterParams::Tiles {
            count,
            max_offset,
            fill,
            foreground,
            background,
            seed,
        } if max_offset.is_finite() && finite(&foreground) && finite(&background) => {
            let mut values = vec![
                30.0,
                count.clamp(1, 99) as f32,
                max_offset.clamp(0.0, 99.0) / 100.0,
                match fill {
                    TileFill::Background => 0.0,
                    TileFill::Foreground => 1.0,
                    TileFill::Inverse => 2.0,
                    TileFill::Unaltered => 3.0,
                },
            ];
            values.extend(seed_halves(seed));
            values.extend(foreground);
            values.extend(background);
            values
        }
        FilterParams::Wind {
            method,
            from_right,
            seed,
        } => {
            let mut values = vec![
                31.0,
                match method {
                    WindMethod::Wind => 0.0,
                    WindMethod::Blast => 1.0,
                    WindMethod::Stagger => 2.0,
                },
                f32::from(u8::from(from_right)),
            ];
            values.extend(seed_halves(seed));
            values
        }
        // `[33, method, sweep, sample limit, centre x, centre y]`.
        FilterParams::RadialBlur {
            amount,
            method,
            quality,
            center_x,
            center_y,
        } if finite(&[amount, center_x, center_y]) => {
            let amount = amount.clamp(0.0, 100.0);
            let (method, sweep) = match method {
                // The arc in radians, or the fraction of the way to the centre.
                RadialMethod::Spin => (0.0, amount.to_radians()),
                RadialMethod::Zoom => (1.0, amount / 200.0),
            };
            let limit = match quality {
                RadialQuality::Draft => 64.0,
                RadialQuality::Good => 256.0,
                RadialQuality::Best => 4096.0,
            };
            vec![33.0, method, sweep, limit, center_x, center_y]
        }
        // `[34, fx, fy, variance, seed, foreground, background]`.
        FilterParams::Fibers {
            variance,
            strength,
            seed,
            foreground,
            background,
        } if finite(&[variance, strength]) && finite(&foreground) && finite(&background) => {
            let variance = variance.clamp(1.0, 64.0);
            // Horizontal frequency rises with variance; vertical falls with strength.
            let fx = 0.08 + variance / 64.0 * 0.6;
            let fy = fx / (2.0 + strength.clamp(1.0, 64.0) * 1.5) * (0.5 + variance / 32.0);
            let mut values = vec![34.0, fx, fy, variance];
            values.extend(seed_halves(seed));
            values.extend(foreground);
            values.extend(background);
            values
        }
        FilterParams::LensFlare {
            brightness,
            center_x,
            center_y,
            lens,
        } if finite(&[brightness, center_x, center_y]) => {
            lens_flare(brightness, center_x, center_y, lens)
        }
        FilterParams::LightingEffects {
            ref lights,
            gloss,
            metallic,
            exposure,
            ambience,
            texture,
            height,
            white_is_high,
        } if finite(&[gloss, metallic, exposure, ambience, height]) => {
            let level = |v: f32| v.clamp(-100.0, 100.0);
            let shine = (level(gloss) + 100.0) / 200.0;
            let mut values = vec![
                36.0,
                height.clamp(0.0, 100.0) / 100.0 * 0.06,
                2f32.powf(1.0 + shine * 7.0),
                shine * 0.7,
                (level(metallic) + 100.0) / 200.0,
                2f32.powf(level(exposure) / 50.0),
                level(ambience) / 100.0 * 0.5,
                match texture {
                    TextureChannel::None => 0.0,
                    TextureChannel::Red => 1.0,
                    TextureChannel::Green => 2.0,
                    TextureChannel::Blue => 3.0,
                    TextureChannel::Alpha => 4.0,
                    TextureChannel::Luminance => 5.0,
                },
                f32::from(u8::from(white_is_high)),
                lights.len() as f32,
            ];
            for light in lights {
                values.extend(encode_light(light)?);
            }
            values
        }
        FilterParams::Displace {
            horizontal,
            vertical,
            stretch,
            undefined,
            ref map,
        } if finite(&[horizontal, vertical]) => {
            displace(horizontal, vertical, stretch, undefined, map.as_deref())?
        }
        // `[38, count, (x, y, radius x, radius y, sine, cosine, arc)...]`.
        FilterParams::SpinBlur { ref pins } => {
            let mut values = vec![38.0, pins.len() as f32];
            for pin in pins {
                let angle = if pin.angle.is_finite() {
                    pin.angle
                } else {
                    0.0
                };
                let (s, c) = angle.to_radians().sin_cos();
                let arc = pin.blur_angle.clamp(0.0, 360.0).to_radians();
                let entry = [pin.x, pin.y, pin.radius_x, pin.radius_y, s, c, arc];
                if !finite(&entry) {
                    return None;
                }
                values.extend(entry);
            }
            values
        }
        // `[39, count, (speed, taper, points, (x, y)...)...]`.
        FilterParams::PathBlur { ref paths } => {
            let mut values = vec![39.0, paths.len() as f32];
            for path in paths {
                let taper = path.taper.clamp(0.0, 100.0) / 100.0;
                if !finite(&[path.speed, taper]) || !path.points.iter().all(|p| finite(p)) {
                    return None;
                }
                values.extend([path.speed.abs(), taper, path.points.len() as f32]);
                values.extend(path.points.iter().flatten());
            }
            values
        }
        FilterParams::SmartBlur {
            radius,
            threshold,
            quality,
            mode,
        } if finite(&[radius, threshold]) => smart_blur(radius, threshold, quality, mode),
        FilterParams::GaussianBlur { .. } | FilterParams::BoxBlur { .. } => separable_blur(params)?,
        FilterParams::Mosaic { cell_size } if cell_size.is_finite() => vec![
            MOSAIC_KIND,
            cell_size.max(1.0).round().min(MAX_BLUR_REACH as f32),
        ],
        FilterParams::Minimum { radius, preserve } => morphology(radius, preserve, false)?,
        FilterParams::Maximum { radius, preserve } => morphology(radius, preserve, true)?,
        FilterParams::MotionBlur { angle, distance } => {
            let taps = motion_blur_taps(angle, distance, MAX_BLUR_REACH as f32)?;
            let mut values = vec![27.0, taps.len() as f32];
            values.extend(
                taps.into_iter()
                    .flat_map(|(dx, dy, weight)| [dx as f32, dy as f32, weight]),
            );
            values
        }
        FilterParams::HighPass { .. } => sharpen(params, 0.0, 0.0, 0.0)?,
        FilterParams::UnsharpMask {
            amount,
            radius,
            threshold,
        } if radius >= 0.0 => sharpen(params, 1.0, amount / 100.0, threshold / 255.0)?,
        FilterParams::SmartSharpen {
            amount,
            reduce_noise,
            ..
        } => sharpen(
            params,
            2.0,
            amount / 100.0,
            (reduce_noise / 100.0).clamp(0.0, 1.0),
        )?,
        FilterParams::SurfaceBlur { radius, threshold } if threshold.is_finite() => {
            histogram(0.0, radius, threshold.max(1.0) / 255.0 * 2.5, false)?
        }
        FilterParams::Median { radius } => histogram(1.0, radius, 0.0, true)?,
        FilterParams::DustAndScratches { radius, threshold } => {
            dust_and_scratches(radius, threshold)?
        }
        _ => return None,
    };
    Some(values)
}

/// `[32, mode, count, threshold, i / 255 for every byte i, (dx, dy)...]`.
///
/// The table lets the shader compare colours in the CPU's `f32` values, so a
/// difference that equals the threshold is decided the same way.
fn smart_blur(radius: f32, threshold: f32, quality: BlurQuality, mode: SmartBlurMode) -> Vec<f32> {
    let r = radius.clamp(0.1, 100.0);
    let reach = r.ceil() as i32;
    let target = match quality {
        BlurQuality::Low => 4,
        BlurQuality::Medium => 7,
        BlurQuality::High => 12,
    };
    let stride = ((reach + target - 1) / target).max(1) as usize;
    let offsets: Vec<(i32, i32)> = (-reach..=reach)
        .step_by(stride)
        .flat_map(|dy| (-reach..=reach).step_by(stride).map(move |dx| (dx, dy)))
        .filter(|(dx, dy)| ((dx * dx + dy * dy) as f32) <= r * r + 0.5)
        .collect();
    let mut values = vec![
        32.0,
        match mode {
            SmartBlurMode::Normal => 0.0,
            SmartBlurMode::EdgeOnly => 1.0,
            SmartBlurMode::OverlayEdge => 2.0,
        },
        offsets.len() as f32,
        threshold.clamp(0.1, 100.0) / 255.0,
    ];
    values.extend((0..=255u8).map(|i| f32::from(i) / 255.0));
    values.extend(
        offsets
            .into_iter()
            .flat_map(|(dx, dy)| [dx as f32, dy as f32]),
    );
    values
}

/// `[35, brightness, centre x, centre y, core, glow, ring radius, ring width,
/// rays, streak, count, (position, radius, red, green, blue, strength)...]`,
/// with the elements of `rust_motion_algo`'s lenses.
fn lens_flare(brightness: f32, center_x: f32, center_y: f32, lens: LensType) -> Vec<f32> {
    let elements: [f32; 6] = match lens {
        LensType::Zoom => [14.0, 90.0, 0.0, 0.0, 0.5, 0.0],
        LensType::Prime35 => [12.0, 70.0, 90.0, 6.0, 0.3, 0.0],
        LensType::Prime105 => [22.0, 130.0, 0.0, 0.0, 0.8, 0.0],
        LensType::MoviePrime => [10.0, 60.0, 0.0, 0.0, 0.2, 1.0],
    };
    let ghosts: &[[f32; 6]] = match lens {
        LensType::Zoom => &[
            [0.35, 10.0, 0.6, 0.8, 1.0, 0.18],
            [0.6, 26.0, 0.5, 1.0, 0.6, 0.10],
            [0.85, 6.0, 1.0, 0.7, 0.4, 0.25],
            [1.25, 40.0, 0.7, 0.5, 1.0, 0.08],
            [1.5, 16.0, 1.0, 0.6, 0.5, 0.15],
            [1.9, 70.0, 0.5, 0.7, 1.0, 0.06],
        ],
        LensType::Prime35 => &[
            [0.7, 18.0, 0.6, 1.0, 0.7, 0.12],
            [1.4, 30.0, 1.0, 0.7, 0.5, 0.09],
        ],
        LensType::Prime105 => &[
            [0.5, 14.0, 1.0, 0.8, 0.5, 0.12],
            [1.6, 50.0, 0.6, 0.7, 1.0, 0.07],
        ],
        LensType::MoviePrime => &[
            [0.4, 8.0, 0.5, 0.7, 1.0, 0.2],
            [1.0, 20.0, 0.4, 0.6, 1.0, 0.12],
            [1.6, 12.0, 0.5, 0.8, 1.0, 0.16],
        ],
    };
    let mut values = vec![
        35.0,
        brightness.clamp(10.0, 300.0) / 100.0,
        center_x,
        center_y,
    ];
    values.extend(elements);
    values.push(ghosts.len() as f32);
    values.extend(ghosts.iter().flatten());
    values
}

/// `[37, shift x, shift y, stretch, edge, map width, map height,
/// (horizontal, vertical) per map pixel...]`; a zero width means no map.
fn displace(
    horizontal: f32,
    vertical: f32,
    stretch: bool,
    undefined: UndefinedAreas,
    map: Option<&Image>,
) -> Option<Vec<f32>> {
    // The kernel's storage buffer holds two values for each map pixel.
    const MAX_MAP_PIXELS: usize = 8 << 20;
    // A map offset of half the range moves a pixel by this many pixels at 100 %.
    const DISPLACE_PX: f32 = 128.0;
    let mut values = vec![
        37.0,
        horizontal / 100.0 * DISPLACE_PX,
        vertical / 100.0 * DISPLACE_PX,
        f32::from(u8::from(stretch)),
        edge_code(undefined),
        0.0,
        0.0,
    ];
    let Some(map) = map.filter(|map| !map.rect.is_empty() && map.ch > 0) else {
        return Some(values);
    };
    let (width, height) = (map.rect.width() as usize, map.rect.height() as usize);
    let pixels = width.checked_mul(height).filter(|&n| n <= MAX_MAP_PIXELS)?;
    if map.data.len() != pixels * map.ch {
        return None;
    }
    // Colour maps shift vertically by their second channel.
    let vertical_channel = usize::from(map.ch >= 3);
    values[5] = width as f32;
    values[6] = height as f32;
    values.extend(
        map.data
            .chunks_exact(map.ch)
            .flat_map(|pixel| [pixel[0], pixel[vertical_channel]]),
    );
    Some(values)
}

/// `[kind, x, y, z, target x, target y, intensity, red, green, blue, radius,
/// direction x, y, z (infinite lights), outer cosine, inner cosine]`.
fn encode_light(light: &Light) -> Option<[f32; 16]> {
    let (s, c) = light.angle.to_radians().sin_cos();
    let elevation = light.elevation.clamp(0.0, 90.0).to_radians();
    let direction = [c * elevation.cos(), -s * elevation.cos(), elevation.sin()];
    let length = direction
        .iter()
        .map(|v| v * v)
        .sum::<f32>()
        .sqrt()
        .max(1e-9);
    let cone = light.cone.clamp(1.0, 89.0);
    let outer = cone.to_radians().cos();
    let inner = (cone * (light.hotspot.clamp(0.0, 100.0) / 100.0))
        .to_radians()
        .cos()
        .max(outer + 1e-4);
    let values = [
        match light.kind {
            LightKind::Infinite => 0.0,
            LightKind::Point => 1.0,
            LightKind::Spot => 2.0,
        },
        light.x,
        light.y,
        light.z,
        light.target_x,
        light.target_y,
        light.intensity.clamp(-100.0, 100.0) / 50.0,
        light.color[0],
        light.color[1],
        light.color[2],
        light.radius,
        direction[0] / length,
        direction[1] / length,
        direction[2] / length,
        outer,
        inner,
    ];
    values.iter().all(|v| v.is_finite()).then_some(values)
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
