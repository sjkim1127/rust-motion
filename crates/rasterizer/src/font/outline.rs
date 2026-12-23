//! Glyph outlines and line metrics, placed to match the rasterized text.

use super::*;
use ab_glyph::OutlineCurve;
use std::fmt::Write as _;
use tiny_skia::{LineCap, LineJoin, PathBuilder, PathSegment, Stroke};

/// Size of one line of text in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextMetrics {
    /// Sum of the glyph advances.
    pub width: f32,
    /// Distance from the baseline to the top of the line.
    pub ascent: f32,
    /// Distance from the baseline to the bottom of the line.
    pub descent: f32,
}

/// Emoji advance used by the native renderer, in em.
const EMOJI_ADVANCE: f32 = 1.08;

fn font_chain(
    text: &str,
    font_size: f32,
    font_weight: u16,
    font_sources: &[String],
    policy: &MediaSecurityPolicy,
) -> Result<Vec<Arc<LoadedFont>>, RasterError> {
    if !font_size.is_finite() || font_size <= 0.0 || font_size > 4096.0 {
        return Err(RasterError::Scene(
            "text font size must be between 0 and 4096".into(),
        ));
    }
    let sources = checked_font_sources(font_sources, policy)?;
    let cache = TEXT_LAYOUT_FONT_CACHE.get_or_init(FontCache::load);
    let fonts = cache
        .font_chain_for_weight(text, font_weight, &sources)
        .map_err(font_asset_error)?;
    if fonts.is_empty() {
        return Err(RasterError::Scene(
            "text requires an explicit or system font".into(),
        ));
    }
    Ok(fonts)
}

/// Split a line into runs the way the native renderer draws it, with `None`
/// standing for an emoji.
fn runs(text: &str) -> Vec<Option<String>> {
    if !text.chars().any(crate::emoji::is_emoji_char) {
        return vec![Some(text.to_string())];
    }
    crate::emoji::split_text_and_emojis(text)
        .into_iter()
        .map(|run| match run {
            crate::emoji::TextRun::Text(part) => Some(part),
            crate::emoji::TextRun::Emoji(_) => None,
        })
        .collect()
}

/// Measure one line with the font chain used for rendering. Font files are
/// checked against `policy`.
pub fn measure_text_line_with_policy(
    text: &str,
    font_size: f32,
    font_sources: &[String],
    policy: &MediaSecurityPolicy,
) -> Result<TextMetrics, RasterError> {
    let fonts = font_chain(text, font_size, 400, font_sources, policy)?;
    let mut width = 0.0;
    for run in runs(text) {
        width += match run {
            Some(part) => measure_text(&part, font_size, &fonts).map_err(font_asset_error)?,
            None => font_size * EMOJI_ADVANCE,
        };
    }
    let (mut ascent, mut descent) = (0.0_f32, 0.0_f32);
    for font in &fonts {
        let scaled = font.raster.as_scaled(font.em_scale(font_size));
        ascent = ascent.max(scaled.ascent());
        descent = descent.max(-scaled.descent());
    }
    Ok(TextMetrics {
        width,
        ascent,
        descent,
    })
}

/// SVG path data for an outline reaching `outline_width` pixels around the
/// glyphs of one line whose baseline starts at `(x, y)`, placed where the native
/// renderer draws the same text. Fill it and draw the text on top.
///
/// Joins are round, so sharp glyph corners do not spike. Emoji have no outline
/// and are skipped. Font files are checked against `policy`.
#[allow(clippy::too_many_arguments)]
pub fn text_outline_path_with_policy(
    text: &str,
    x: f32,
    y: f32,
    font_size: f32,
    font_weight: u16,
    font_sources: &[String],
    outline_width: f32,
    policy: &MediaSecurityPolicy,
) -> Result<String, RasterError> {
    if !outline_width.is_finite() || outline_width <= 0.0 || outline_width > 1024.0 {
        return Err(RasterError::Scene(
            "text outline width must be between 0 and 1024".into(),
        ));
    }
    let fonts = font_chain(text, font_size, font_weight, font_sources, policy)?;
    // Synthetic bold grows the fill of loaded fonts right and down, so their
    // outline is centered on the thickened glyph.
    let grow = synthetic_bold_radius(font_weight) as f32 / 2.0;
    let mut own_paths = PathBuilder::new();
    let mut loaded_paths = PathBuilder::new();
    let mut pen_x = x;
    for run in runs(text) {
        let Some(part) = run else {
            pen_x += font_size * EMOJI_ADVANCE;
            continue;
        };
        let (glyphs, advance) = shape_runs(&part, font_size, &fonts).map_err(font_asset_error)?;
        // The rasterizer shifts a line right when a glyph overhangs its start,
        // and blits it on whole pixels.
        let shift = -glyphs
            .iter()
            .filter_map(|shaped| shaped.font.raster.outline_glyph(shaped.glyph.clone()))
            .map(|outlined| outlined.px_bounds().min.x.floor())
            .fold(0.0, f32::min);
        for shaped in &glyphs {
            let (left, baseline) = (pen_x.floor() + shift, y.floor());
            if shaped.font.built_in.is_some() {
                append_glyph(&mut own_paths, shaped, left, baseline);
            } else {
                append_glyph(&mut loaded_paths, shaped, left + grow, baseline + grow);
            }
        }
        pen_x += advance;
    }
    let outline = |paths: PathBuilder, width: f32| {
        let stroke = Stroke {
            // A stroke is centered on the glyph edge.
            width: width * 2.0,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        paths
            .finish()
            .and_then(|path| path.stroke(&stroke, 2.0))
            .map_or_else(String::new, |path| svg_path_data(&path))
    };
    Ok(outline(own_paths, outline_width) + &outline(loaded_paths, outline_width + grow))
}

fn append_glyph(path: &mut PathBuilder, shaped: &ShapedGlyph, x: f32, y: f32) {
    let font = &shaped.font.raster;
    let Some(outline) = font.outline(shaped.glyph.id) else {
        return;
    };
    let height = font.height_unscaled();
    let (sx, sy) = (shaped.glyph.scale.x / height, shaped.glyph.scale.y / height);
    let origin = shaped.glyph.position;
    // Font units grow upwards; scene pixels grow downwards.
    let map = |p: ab_glyph::Point| (x + origin.x + p.x * sx, y + origin.y - p.y * sy);
    let mut end = None;
    for curve in &outline.curves {
        let start = match *curve {
            OutlineCurve::Line(p, _) | OutlineCurve::Quad(p, ..) | OutlineCurve::Cubic(p, ..) => p,
        };
        if end != Some(start) {
            if end.is_some() {
                path.close();
            }
            let (px, py) = map(start);
            path.move_to(px, py);
        }
        end = Some(match *curve {
            OutlineCurve::Line(_, p) => {
                let (px, py) = map(p);
                path.line_to(px, py);
                p
            }
            OutlineCurve::Quad(_, c, p) => {
                let ((cx, cy), (px, py)) = (map(c), map(p));
                path.quad_to(cx, cy, px, py);
                p
            }
            OutlineCurve::Cubic(_, a, b, p) => {
                let ((ax, ay), (bx, by), (px, py)) = (map(a), map(b), map(p));
                path.cubic_to(ax, ay, bx, by, px, py);
                p
            }
        });
    }
    if end.is_some() {
        path.close();
    }
}

fn svg_path_data(path: &tiny_skia::Path) -> String {
    let mut data = String::new();
    for segment in path.segments() {
        // Writing to a String cannot fail.
        let _ = match segment {
            PathSegment::MoveTo(p) => write!(data, "M{:.2} {:.2}", p.x, p.y),
            PathSegment::LineTo(p) => write!(data, "L{:.2} {:.2}", p.x, p.y),
            PathSegment::QuadTo(c, p) => {
                write!(data, "Q{:.2} {:.2} {:.2} {:.2}", c.x, c.y, p.x, p.y)
            }
            PathSegment::CubicTo(a, b, p) => write!(
                data,
                "C{:.2} {:.2} {:.2} {:.2} {:.2} {:.2}",
                a.x, a.y, b.x, b.y, p.x, p.y
            ),
            PathSegment::Close => write!(data, "Z"),
        };
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(outline_width: f32) -> (f32, f32) {
        let path = text_outline_path_with_policy(
            "H",
            100.0,
            100.0,
            50.0,
            400,
            &["<bundled:RustMotionSans>".to_string()],
            outline_width,
            &MediaSecurityPolicy::Permissive,
        )
        .expect("outline");
        let numbers: Vec<f32> = path
            .split(|c: char| c.is_ascii_alphabetic() || c == ' ')
            .filter_map(|part| part.parse().ok())
            .collect();
        let xs = || numbers.iter().copied().step_by(2);
        (xs().fold(f32::MAX, f32::min), xs().fold(f32::MIN, f32::max))
    }

    #[test]
    fn outline_reaches_the_requested_width_beyond_the_glyph() {
        let (thin_left, thin_right) = bounds(1.0);
        let (wide_left, wide_right) = bounds(5.0);
        assert!((thin_left - wide_left - 4.0).abs() < 0.1);
        assert!((wide_right - thin_right - 4.0).abs() < 0.1);
        assert!(thin_left > 100.0 && thin_right < 150.0);
    }
}
