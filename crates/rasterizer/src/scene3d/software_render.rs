//! Draws a [`Scene3D`] onto a `tiny-skia` pixmap with the CPU reference rasterizer.

use super::frame::{place_viewport, Viewport3D, MAX_VIEWPORT_SIDE};
use super::prepare::prepare;
use super::raster;
use super::scene::Scene3D;
use tiny_skia::{FilterQuality, IntSize, Pixmap, PixmapPaint, Transform};

/// Largest area of the off-screen image of a rotated, skewed or flipped viewport, as the
/// square of this multiple of the canvas's larger side.
const OFFSCREEN_LIMIT: f32 = 2.0;

/// Renders the viewport `[x, y, w, h]` of a [`Scene3D`] onto `pixmap` under `transform`,
/// composited with `opacity`.
///
/// The scene draws inside its viewport only. Under a translation with a positive scale the
/// viewport edges snap to whole pixels; otherwise the viewport is drawn off screen and
/// resampled onto the canvas.
#[allow(clippy::too_many_arguments)]
pub fn render_scene3d_software(
    scene: &Scene3D,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    opacity: f32,
    pixmap: &mut Pixmap,
    transform: Transform,
) {
    let canvas_side = pixmap.width().max(pixmap.height());
    render_scene3d_on_canvas(scene, x, y, w, h, opacity, pixmap, transform, canvas_side);
}

/// [`render_scene3d_software`] onto a pixmap that may hold only a part of a canvas whose
/// longer side is `canvas_side`, which limits the size of the off-screen image.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_scene3d_on_canvas(
    scene: &Scene3D,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    opacity: f32,
    pixmap: &mut Pixmap,
    transform: Transform,
    canvas_side: u32,
) {
    if !(w > 0.0 && h > 0.0 && opacity > 0.0) {
        return;
    }
    let mut paint = PixmapPaint {
        opacity: opacity.min(1.0),
        ..PixmapPaint::default()
    };
    match place_viewport(x, y, w, h, transform, pixmap.width(), pixmap.height()) {
        Some(None) => {}
        Some(Some(placement)) => {
            if opacity.min(1.0) >= 1.0 {
                let frame = prepare(scene, &placement.viewport);
                let dst_width = pixmap.width() as usize;
                raster::render_into(
                    &frame,
                    pixmap.data_mut(),
                    dst_width,
                    placement.origin[0] as usize,
                    placement.origin[1] as usize,
                );
            } else if let Some(image) = render_scene3d_viewport(scene, &placement.viewport) {
                pixmap.draw_pixmap(
                    placement.origin[0] as i32,
                    placement.origin[1] as i32,
                    image.as_ref(),
                    &paint,
                    Transform::identity(),
                    None,
                );
            }
        }
        None => {
            let canvas = f64::from(canvas_side);
            // The size of the viewport in canvas pixels.
            let width = f64::from(w * transform.sx.hypot(transform.ky));
            let height = f64::from(h * transform.kx.hypot(transform.sy));
            // An image over the limit shrinks in both directions alike, which keeps the
            // proportions of the projection.
            let limit = (f64::from(OFFSCREEN_LIMIT) * canvas).powi(2);
            let shrink = (limit / (width * height))
                .sqrt()
                .min(f64::from(MAX_VIEWPORT_SIDE) / width.max(height))
                .min(1.0);
            let (width, height) = ((width * shrink).round(), (height * shrink).round());
            // Also rejects NaN, which an infinite side gives too.
            if !(width >= 1.0 && height >= 1.0) {
                return;
            }
            let (width, height) = (width as f32, height as f32);
            let viewport = Viewport3D::full(width as u32, height as u32);
            if let Some(image) = render_scene3d_viewport(scene, &viewport) {
                paint.quality = FilterQuality::Bilinear;
                let place = transform
                    .pre_translate(x, y)
                    .pre_scale(w / width, h / height);
                pixmap.draw_pixmap(0, 0, image.as_ref(), &paint, place, None);
            }
        }
    }
}

/// The premultiplied image of the crop of `viewport`, or `None` if it has no pixels.
pub(crate) fn render_scene3d_viewport(scene: &Scene3D, viewport: &Viewport3D) -> Option<Pixmap> {
    if !viewport.is_valid() {
        return None;
    }
    let size = IntSize::from_wh(viewport.crop_width, viewport.crop_height)?;
    Pixmap::from_vec(raster::render(&prepare(scene, viewport)), size)
}
