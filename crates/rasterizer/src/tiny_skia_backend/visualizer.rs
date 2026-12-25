//! Audio spectrum, waveform, and radial visualizer rendering.

use super::shapes::build_rounded_rect;
use super::RenderResources;
use crate::backend::RasterError;
use crate::scene::Color;
use tiny_skia::{FillRule, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform};

/// One outline of a visualizer, in node coordinates: filled, or stroked when it
/// carries a stroke.
struct Mark {
    path: Path,
    color: [u8; 4],
    stroke: Option<Stroke>,
}

impl Mark {
    fn draw(&self, pixmap: &mut Pixmap, transform: Transform) {
        let mut paint = Paint::default();
        let [r, g, b, a] = self.color;
        paint.set_color_rgba8(r, g, b, a);
        paint.anti_alias = true;
        match &self.stroke {
            Some(stroke) => pixmap.stroke_path(&self.path, &paint, stroke, transform, None),
            None => pixmap.fill_path(&self.path, &paint, FillRule::Winding, transform, None),
        }
    }
}

pub(crate) fn render_audio_visualizer(
    pixmap: &mut Pixmap,
    resources: &RenderResources<'_>,
    src: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Color,
    style: &crate::scene::VisualizerStyle,
    time: f64,
    transform: Transform,
) -> Result<(), RasterError> {
    for mark in marks(resources, src, x, y, w, h, color, style, time)? {
        mark.draw(pixmap, transform);
    }
    Ok(())
}

/// The visualizer under `transform`, drawn into a picture just large enough for
/// its part of a `canvas`: the canvas position of the top left corner and the
/// pixels, with straight alpha. `None` if it shows nothing there.
#[cfg(feature = "gpu")]
pub(crate) fn visualizer_picture(
    resources: &RenderResources<'_>,
    src: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Color,
    style: &crate::scene::VisualizerStyle,
    time: f64,
    transform: Transform,
    canvas: (u32, u32),
) -> Result<Option<(u32, u32, image::RgbaImage)>, RasterError> {
    let marks = marks(resources, src, x, y, w, h, color, style, time)?;
    let mut area: Option<Rect> = None;
    for mark in &marks {
        // Round caps and joins stay within half the width of the path.
        let reach = mark
            .stroke
            .as_ref()
            .map_or(0.0, |stroke| stroke.width / 2.0);
        let bounds = mark.path.bounds();
        let Some(outline) = Rect::from_ltrb(
            bounds.left() - reach,
            bounds.top() - reach,
            bounds.right() + reach,
            bounds.bottom() + reach,
        )
        .and_then(|rect| rect.transform(transform)) else {
            continue;
        };
        area = match area {
            None => Some(outline),
            Some(area) => Rect::from_ltrb(
                area.left().min(outline.left()),
                area.top().min(outline.top()),
                area.right().max(outline.right()),
                area.bottom().max(outline.bottom()),
            ),
        };
    }
    let Some(area) = area else {
        return Ok(None);
    };
    // Two pixels of margin cover antialiasing and hairlines.
    let left = (area.left().floor() - 2.0).clamp(0.0, canvas.0 as f32) as u32;
    let top = (area.top().floor() - 2.0).clamp(0.0, canvas.1 as f32) as u32;
    let right = (area.right().ceil() + 2.0).clamp(0.0, canvas.0 as f32) as u32;
    let bottom = (area.bottom().ceil() + 2.0).clamp(0.0, canvas.1 as f32) as u32;
    let Some(mut pixmap) = Pixmap::new(right.saturating_sub(left), bottom.saturating_sub(top))
    else {
        return Ok(None);
    };
    let shifted = transform.post_translate(-(left as f32), -(top as f32));
    for mark in &marks {
        mark.draw(&mut pixmap, shifted);
    }
    let mut pixels = Vec::with_capacity(pixmap.data().len());
    for pixel in pixmap.pixels() {
        let straight = pixel.demultiply();
        pixels.extend_from_slice(&[
            straight.red(),
            straight.green(),
            straight.blue(),
            straight.alpha(),
        ]);
    }
    Ok(
        image::RgbaImage::from_raw(pixmap.width(), pixmap.height(), pixels)
            .map(|image| (left, top, image)),
    )
}

/// The outlines a visualizer draws, back to front.
fn marks(
    resources: &RenderResources<'_>,
    src: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: Color,
    style: &crate::scene::VisualizerStyle,
    time: f64,
) -> Result<Vec<Mark>, RasterError> {
    resources.security.validate_path(src)?;
    let solid = [color.r, color.g, color.b, color.a];
    let mut marks = Vec::new();
    let mut fill = |path: Path| {
        marks.push(Mark {
            path,
            color: solid,
            stroke: None,
        });
    };

    match style {
        crate::scene::VisualizerStyle::Bars {
            count,
            gap,
            radius,
            mirror,
        } => {
            let n_bars = (*count).max(1);
            let bins = resources
                .audios
                .get_spectrum_with_policy(src, time, n_bars, resources.security)
                .unwrap_or_else(|_| vec![0.0; n_bars]);
            let total_gap = gap * (n_bars - 1) as f32;
            let bar_width = ((w - total_gap) / n_bars as f32).max(1.0);

            for (i, &mag) in bins.iter().enumerate() {
                let bx = x + i as f32 * (bar_width + gap);
                let bar_h = (mag * h).max(2.0);

                let (by, bh) = if *mirror {
                    let half_h = bar_h * 0.5;
                    let cy = y + h * 0.5;
                    (cy - half_h, bar_h)
                } else {
                    (y + h - bar_h, bar_h)
                };

                if let Some(rect) = Rect::from_xywh(bx, by, bar_width, bh) {
                    if *radius > 0.0 {
                        if let Some(path) = build_rounded_rect(bx, by, bar_width, bh, *radius) {
                            fill(path);
                        }
                    } else {
                        fill(PathBuilder::from_rect(rect));
                    }
                }
            }
        }
        crate::scene::VisualizerStyle::Wave {
            stroke_width,
            filled,
        } => {
            let n_points = ((w / 4.0) as usize).clamp(16, 256);
            let window_secs = 0.05; // 50ms window
            let points = resources
                .audios
                .get_waveform_slice_with_policy(
                    src,
                    time,
                    window_secs,
                    n_points,
                    resources.security,
                )
                .unwrap_or_else(|_| vec![0.0; n_points]);

            if points.len() < 2 {
                return Ok(marks);
            }

            let mid_y = y + h * 0.5;
            let half_h = h * 0.45;
            let step_x = w / (points.len() - 1) as f32;

            let mut pb = PathBuilder::new();
            pb.move_to(x, mid_y + points[0] * half_h);

            for (i, &val) in points.iter().enumerate().skip(1) {
                let px = x + i as f32 * step_x;
                let py = mid_y + val * half_h;
                pb.line_to(px, py);
            }

            if *filled {
                let mut fill_pb = pb.clone();
                fill_pb.line_to(x + w, y + h);
                fill_pb.line_to(x, y + h);
                fill_pb.close();
                if let Some(path) = fill_pb.finish() {
                    marks.push(Mark {
                        path,
                        color: [color.r, color.g, color.b, (color.a as f32 * 0.35) as u8],
                        stroke: None,
                    });
                }
            }

            if let Some(path) = pb.finish() {
                let stroke = Stroke {
                    width: *stroke_width,
                    line_cap: tiny_skia::LineCap::Round,
                    line_join: tiny_skia::LineJoin::Round,
                    ..Default::default()
                };
                marks.push(Mark {
                    path,
                    color: solid,
                    stroke: Some(stroke),
                });
            }
        }
        crate::scene::VisualizerStyle::Radial {
            radius,
            bar_count,
            bar_length,
        } => {
            let n_bars = (*bar_count).max(8);
            let bins = resources
                .audios
                .get_spectrum_with_policy(src, time, n_bars, resources.security)
                .unwrap_or_else(|_| vec![0.0; n_bars]);

            let cx = x + w * 0.5;
            let cy = y + h * 0.5;
            let r_base = *radius;

            let stroke = Stroke {
                width: (2.0 * std::f32::consts::PI * r_base / n_bars as f32 * 0.6).clamp(1.5, 6.0),
                line_cap: tiny_skia::LineCap::Round,
                ..Default::default()
            };

            for (i, &mag) in bins.iter().enumerate() {
                let angle = (i as f32 / n_bars as f32) * 2.0 * std::f32::consts::PI
                    - std::f32::consts::FRAC_PI_2;
                let cos_a = angle.cos();
                let sin_a = angle.sin();

                let len = (mag * bar_length).max(3.0);
                let x0 = cx + cos_a * r_base;
                let y0 = cy + sin_a * r_base;
                let x1 = cx + cos_a * (r_base + len);
                let y1 = cy + sin_a * (r_base + len);

                let mut pb = PathBuilder::new();
                pb.move_to(x0, y0);
                pb.line_to(x1, y1);
                if let Some(path) = pb.finish() {
                    marks.push(Mark {
                        path,
                        color: solid,
                        stroke: Some(stroke.clone()),
                    });
                }
            }
        }
    }

    Ok(marks)
}
