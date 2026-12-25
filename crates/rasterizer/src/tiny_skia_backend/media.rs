//! Media image fitting, scaling, and Pixmap conversion.

use crate::backend::RasterError;
use crate::image_cache::ImageCache;
use crate::scene::ImageFit;
use crate::security::MediaSecurityPolicy;
use crate::time_remap::{FrameInterpolationMode, OpticalFlowEngine};
use crate::video_cache::VideoFrameCache;
use image::{imageops, RgbaImage};
use std::sync::Arc;
use tiny_skia::{IntSize, Pixmap, PixmapPaint, Transform};

pub(crate) const MAX_IMAGE_NODE_PIXELS: u64 = 16 * 1024 * 1024;

pub(crate) fn rounded_dimension(value: f32) -> u32 {
    if !value.is_finite() || value <= 0.0 {
        0
    } else {
        value.round().clamp(1.0, u32::MAX as f32) as u32
    }
}

/// The picture a video node shows at `time`, its source time after any time
/// remap. Frame blending and pixel motion mix the two samples around it.
pub(crate) fn video_picture(
    videos: &VideoFrameCache,
    src: &str,
    time: f64,
    interpolation: FrameInterpolationMode,
    sampling_fps: f64,
    looped: bool,
    security: &MediaSecurityPolicy,
) -> Result<Arc<RgbaImage>, RasterError> {
    let load = |time| videos.load_with_policy(src, time, sampling_fps, looped, security);
    if interpolation == FrameInterpolationMode::FrameRepeat {
        return load(time);
    }
    let exact_frame = time * sampling_fps;
    let f0 = exact_frame.floor();
    let alpha = (exact_frame - f0) as f32;
    let t0 = f0 / sampling_fps;
    let t1 = (f0 + 1.0) / sampling_fps;

    let img0 = load(t0)?;
    if alpha <= 0.001 {
        return Ok(img0);
    }
    let img1 = load(t1)?;
    if alpha >= 0.999 {
        return Ok(img1);
    }

    let as_pixmap = |image: &RgbaImage| {
        IntSize::from_wh(image.width(), image.height())
            .and_then(|size| Pixmap::from_vec(image.as_raw().clone(), size))
    };
    let (Some(px0), Some(px1)) = (as_pixmap(&img0), as_pixmap(&img1)) else {
        return Ok(img0);
    };
    let interpolated = OpticalFlowEngine::interpolate_frames(&px0, &px1, alpha, interpolation)
        .ok()
        .and_then(|mixed| {
            RgbaImage::from_raw(mixed.width(), mixed.height(), mixed.take()).map(Arc::new)
        });
    // Frames of one video share a size; if they ever do not, show the nearer
    // source frame instead of mixing unrelated pixel coordinates.
    Ok(interpolated.unwrap_or(if alpha < 0.5 { img0 } else { img1 }))
}

/// Draws a still image, keeping its resized form for later frames.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_image(
    pixmap: &mut Pixmap,
    images: &ImageCache,
    source: &Arc<RgbaImage>,
    src: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    fit: ImageFit,
    opacity: f32,
    transform: Transform,
) -> Result<(), RasterError> {
    let Some((width, height)) = destination_size(src, w, h)? else {
        return Ok(());
    };
    let fitted = images
        .fitted(source, width, height, fit)
        .ok_or_else(|| too_large(src))?;
    blit(
        pixmap,
        &fitted.pixmap,
        fitted.opaque,
        x,
        y,
        opacity,
        transform,
    );
    Ok(())
}

/// The pixel size of a media node, `None` when it covers nothing.
fn destination_size(src: &str, w: f32, h: f32) -> Result<Option<(u32, u32)>, RasterError> {
    let width = rounded_dimension(w);
    let height = rounded_dimension(h);
    if width == 0 || height == 0 {
        return Ok(None);
    }
    if u64::from(width) * u64::from(height) > MAX_IMAGE_NODE_PIXELS {
        return Err(RasterError::MediaAsset {
            path: src.into(),
            reason: format!(
                "destination {width}x{height} exceeds the {} pixel safety limit",
                MAX_IMAGE_NODE_PIXELS
            ),
        });
    }
    Ok(Some((width, height)))
}

fn too_large(src: &str) -> RasterError {
    RasterError::MediaAsset {
        path: src.into(),
        reason: "media dimensions are too large for the rasterizer".into(),
    }
}

pub(crate) fn is_opaque(pixmap: &Pixmap) -> bool {
    pixmap.data().chunks_exact(4).all(|pixel| pixel[3] == 255)
}

/// Draws `media` with its top left corner at (`x`, `y`) rounded to pixels.
/// `opaque` states that every pixel of `media` is.
fn blit(
    pixmap: &mut Pixmap,
    media: &Pixmap,
    opaque: bool,
    x: f32,
    y: f32,
    opacity: f32,
    transform: Transform,
) {
    let (x, y) = (x.round() as i32, y.round() as i32);
    if opacity >= 1.0 {
        if let Some((dx, dy)) = whole_pixel_shift(transform) {
            composite(pixmap, media, opaque, i64::from(x) + dx, i64::from(y) + dy);
            return;
        }
    }
    let paint = PixmapPaint {
        opacity: opacity.clamp(0.0, 1.0),
        ..Default::default()
    };
    pixmap.draw_pixmap(x, y, media.as_ref(), &paint, transform, None);
}

/// The shift of a transform that only moves by whole pixels.
fn whole_pixel_shift(transform: Transform) -> Option<(i64, i64)> {
    // Beyond this, pixel centres lose precision in `f32`.
    const LIMIT: f32 = (1 << 20) as f32;
    let Transform {
        sx,
        kx,
        ky,
        sy,
        tx,
        ty,
    } = transform;
    let whole = |v: f32| v.fract() == 0.0 && v.abs() <= LIMIT;
    (sx == 1.0 && sy == 1.0 && kx == 0.0 && ky == 0.0 && whole(tx) && whole(ty))
        .then_some((tx as i64, ty as i64))
}

/// Source over of the part of `media` that lands on `pixmap` at (`x`, `y`),
/// without `tiny-skia`'s per-pixel pipeline.
fn composite(pixmap: &mut Pixmap, media: &Pixmap, opaque: bool, x: i64, y: i64) {
    let (width, height) = (i64::from(pixmap.width()), i64::from(pixmap.height()));
    let (media_width, media_height) = (i64::from(media.width()), i64::from(media.height()));
    let (left, top) = (x.max(0), y.max(0));
    let right = x.saturating_add(media_width).min(width);
    let bottom = y.saturating_add(media_height).min(height);
    if left >= right || top >= bottom {
        return;
    }
    let row = (right - left) as usize * 4;
    let target = pixmap.data_mut();
    for line in top..bottom {
        let to = (line * width + left) as usize * 4;
        let from = ((line - y) * media_width + left - x) as usize * 4;
        let (target, source) = (&mut target[to..to + row], &media.data()[from..from + row]);
        if opaque {
            target.copy_from_slice(source);
        } else {
            blend_row(target, source);
        }
    }
}

/// Premultiplied source over: `s + d * (255 - sa) / 255`, rounded to nearest.
/// The quotient is never halfway between integers, so this is the value the
/// floating point pipeline of `tiny-skia` rounds to.
fn blend_row(target: &mut [u8], source: &[u8]) {
    for (target, source) in target.chunks_exact_mut(4).zip(source.chunks_exact(4)) {
        let remain = 255 - u16::from(source[3]);
        for (target, source) in target.iter_mut().zip(source) {
            let scaled = u16::from(*target) * remain + 128;
            *target = source.saturating_add(((scaled + (scaled >> 8)) >> 8) as u8);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_media(
    pixmap: &mut Pixmap,
    source: &RgbaImage,
    src: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    fit: ImageFit,
    opacity: f32,
    transform: Transform,
) -> Result<(), RasterError> {
    draw_media_with_filter(
        pixmap,
        source,
        src,
        x,
        y,
        w,
        h,
        fit,
        opacity,
        transform,
        imageops::FilterType::Lanczos3,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_video_media(
    pixmap: &mut Pixmap,
    source: &RgbaImage,
    src: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    fit: ImageFit,
    opacity: f32,
    transform: Transform,
) -> Result<(), RasterError> {
    draw_media_with_filter(
        pixmap,
        source,
        src,
        x,
        y,
        w,
        h,
        fit,
        opacity,
        transform,
        imageops::FilterType::Triangle,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_media_with_filter(
    pixmap: &mut Pixmap,
    source: &RgbaImage,
    src: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    fit: ImageFit,
    opacity: f32,
    transform: Transform,
    resize_filter: imageops::FilterType,
) -> Result<(), RasterError> {
    let Some((width, height)) = destination_size(src, w, h)? else {
        return Ok(());
    };
    let fitted = fit_image_with_filter(source, width, height, fit, resize_filter);
    let media_pixmap = rgba_to_pixmap(fitted).ok_or_else(|| too_large(src))?;
    let opaque = is_opaque(&media_pixmap);
    blit(pixmap, &media_pixmap, opaque, x, y, opacity, transform);
    Ok(())
}

pub(crate) fn fit_image_with_filter(
    source: &RgbaImage,
    width: u32,
    height: u32,
    fit: ImageFit,
    resize_filter: imageops::FilterType,
) -> RgbaImage {
    let mut output = RgbaImage::new(width, height);
    if source.width() == 0 || source.height() == 0 || width == 0 || height == 0 {
        return output;
    }

    let effective_fit = match fit {
        ImageFit::ScaleDown if source.width() <= width && source.height() <= height => {
            ImageFit::None
        }
        ImageFit::ScaleDown => ImageFit::Contain,
        other => other,
    };

    match effective_fit {
        ImageFit::Fill => imageops::resize(source, width, height, resize_filter),
        ImageFit::Cover => {
            let scale =
                (width as f64 / source.width() as f64).max(height as f64 / source.height() as f64);
            let scaled_width = ((source.width() as f64 * scale).ceil() as u32).max(width);
            let scaled_height = ((source.height() as f64 * scale).ceil() as u32).max(height);
            let resized = imageops::resize(source, scaled_width, scaled_height, resize_filter);
            let crop_x = (scaled_width - width) / 2;
            let crop_y = (scaled_height - height) / 2;
            imageops::crop_imm(&resized, crop_x, crop_y, width, height).to_image()
        }
        ImageFit::Contain => {
            let scale =
                (width as f64 / source.width() as f64).min(height as f64 / source.height() as f64);
            let scaled_width = ((source.width() as f64 * scale).round() as u32).clamp(1, width);
            let scaled_height = ((source.height() as f64 * scale).round() as u32).clamp(1, height);
            let resized = imageops::resize(source, scaled_width, scaled_height, resize_filter);
            imageops::overlay(
                &mut output,
                &resized,
                ((width - scaled_width) / 2) as i64,
                ((height - scaled_height) / 2) as i64,
            );
            output
        }
        ImageFit::None => {
            imageops::overlay(
                &mut output,
                source,
                (width as i64 - source.width() as i64) / 2,
                (height as i64 - source.height() as i64) / 2,
            );
            output
        }
        ImageFit::ScaleDown => unreachable!("scale-down is normalized above"),
    }
}

pub(crate) fn rgba_to_pixmap(image: RgbaImage) -> Option<Pixmap> {
    let size = IntSize::from_wh(image.width(), image.height())?;
    let mut data = image.into_raw();
    crate::alpha::premultiply_alpha(&mut data);
    Pixmap::from_vec(data, size)
}

/// A pixmap of a rendered frame, which is premultiplied as a pixmap is.
pub(crate) fn frame_to_pixmap(frame: RgbaImage) -> Option<Pixmap> {
    let size = IntSize::from_wh(frame.width(), frame.height())?;
    Pixmap::from_vec(frame.into_raw(), size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patterned(width: u32, height: u32, alpha: impl Fn(u32, u32) -> u8) -> Pixmap {
        let image = RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([(x * 29) as u8, (y * 31) as u8, (x * y) as u8, alpha(x, y)])
        });
        rgba_to_pixmap(image).unwrap()
    }

    /// Every premultiplied source channel and alpha over every destination value.
    #[test]
    fn blending_matches_draw_pixmap_for_all_values() {
        let pairs: Vec<[u8; 2]> = (0..=255u8)
            .flat_map(|alpha| (0..=alpha).map(move |value| [value, alpha]))
            .collect();
        let (width, height) = (4096, (pairs.len() * 256 / 4096) as u32);
        let mut media = Pixmap::new(width, height).unwrap();
        let mut background = Pixmap::new(width, height).unwrap();
        for (index, (source, target)) in media
            .data_mut()
            .chunks_exact_mut(4)
            .zip(background.data_mut().chunks_exact_mut(4))
            .enumerate()
        {
            let [value, alpha] = pairs[index / 256];
            source.copy_from_slice(&[value, value, value, alpha]);
            target.fill((index % 256) as u8);
        }
        let mut actual = background.clone();
        composite(&mut actual, &media, false, 0, 0);
        let mut expected = background;
        expected.draw_pixmap(
            0,
            0,
            media.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        assert!(actual.data() == expected.data());
    }

    /// The shortcut must write exactly what `draw_pixmap` does.
    #[test]
    fn media_matches_draw_pixmap() {
        let background = patterned(23, 19, |x, y| (x * 11 + y) as u8);
        let opaque = patterned(9, 7, |_, _| 255);
        let translucent = patterned(9, 7, |x, _| 200 + x as u8);
        let positions = [
            (0.0, 0.0),
            (3.4, 5.5),
            (-4.0, -2.0),
            (20.0, 16.0),
            (-9.0, 0.0),
            (23.0, 3.0),
            (1.0e9, -1.0e9),
        ];
        let transforms = [
            Transform::identity(),
            Transform::from_translate(5.0, -3.0),
            Transform::from_translate(0.5, 0.0),
            Transform::from_scale(2.0, 2.0),
        ];
        for media in [&opaque, &translucent] {
            for (x, y) in positions {
                for transform in transforms {
                    for opacity in [1.0, 0.5] {
                        let mut actual = background.clone();
                        blit(
                            &mut actual,
                            media,
                            is_opaque(media),
                            x,
                            y,
                            opacity,
                            transform,
                        );
                        let mut expected = background.clone();
                        expected.draw_pixmap(
                            x.round() as i32,
                            y.round() as i32,
                            media.as_ref(),
                            &PixmapPaint {
                                opacity,
                                ..Default::default()
                            },
                            transform,
                            None,
                        );
                        assert!(
                            actual.data() == expected.data(),
                            "({x}, {y}) opacity {opacity} {transform:?}"
                        );
                    }
                }
            }
        }
    }
}
