//! Pictures too large to upload as a GPU texture.
//!
//! The frame size is checked on its own, but a picture drawn in a frame is
//! uploaded at its own size. A scene holding one over the adapter's limit is
//! rendered by the CPU as a whole, before any of it reaches the GPU: handing
//! over one pass would blend its layers against the wrong backdrop.
//!
//! Sizes known only while drawing, such as a shader over the limit, are left to
//! the device, which reports an error.

use crate::scene::SceneNode;
use crate::tiny_skia_backend::TinySkiaBackend;
use crate::video_cache::VideoFrameCache;

/// The size of the first picture in `nodes` that does not fit a texture of
/// `max` pixels a side.
pub(crate) fn oversized_picture(
    nodes: &[SceneNode],
    max: u32,
    cpu: &TinySkiaBackend,
    videos: &VideoFrameCache,
) -> Option<(u32, u32)> {
    let find = |nodes: &[SceneNode]| oversized_picture(nodes, max, cpu, videos);
    nodes.iter().find_map(|node| {
        let size = match node {
            SceneNode::Group { children, .. } | SceneNode::NullObject { children, .. } => {
                return find(children)
            }
            SceneNode::Layer { mask, children, .. } => {
                return mask.as_deref().and_then(find).or_else(|| find(children))
            }
            SceneNode::TrackMatte { target, matte, .. } => {
                return find(std::slice::from_ref(&**target))
                    .or_else(|| find(std::slice::from_ref(&**matte)))
            }
            // A source that does not load is reported by the render itself.
            SceneNode::Image { src, .. } => cpu.image_size(src)?,
            SceneNode::Gif { src, .. } => cpu.gif_size(src)?,
            SceneNode::Video { src, .. } => videos.dimensions(src, cpu.security_policy())?,
            SceneNode::Lottie { w, h, .. } => (side(*w), side(*h)),
            SceneNode::AnimatedStroke { stroke, .. } => stroke_extent(stroke)?,
            _ => return None,
        };
        (size.0 > max || size.1 > max).then_some(size)
    })
}

fn side(length: f32) -> u32 {
    length.round().max(1.0) as u32
}

/// An upper bound on the patch a stroke is painted into: every dab, out to
/// where a soft tip fades or the corner of a sampled one.
fn stroke_extent(stroke: &rust_motion_paint::Stroke) -> Option<(u32, u32)> {
    let hardness = stroke.brush.hardness;
    let [left, top, right, bottom] = rust_motion_paint::dabs(stroke)
        .iter()
        .map(|dab| {
            let reach = rust_motion_paint::tip_reach(dab.radius, hardness)
                .max(dab.radius * std::f32::consts::SQRT_2);
            // Two pixels for the rounding of the dab to the grid.
            let reach = f64::from(reach) + 2.0;
            [
                dab.center.x - reach,
                dab.center.y - reach,
                dab.center.x + reach,
                dab.center.y + reach,
            ]
        })
        .reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        })?;
    Some((side((right - left) as f32), side((bottom - top) as f32)))
}

#[cfg(test)]
mod tests {
    use super::stroke_extent;
    use rust_motion_paint::{BrushSettings, Stroke, StrokePoint};

    // A soft tip paints well past its radius, and scatter moves dabs away from
    // the points, so the points and the brush size alone come out too small.
    #[test]
    fn the_stroke_estimate_covers_what_the_brush_paints() {
        let soft = BrushSettings {
            size: 40.0,
            hardness: 0.0,
            ..BrushSettings::default()
        };
        let mut scattered = soft.clone();
        scattered.scattering.enabled = true;
        scattered.scattering.scatter.jitter = 4.0;
        scattered.scattering.both_axes = true;

        for (name, brush) in [("soft", soft), ("scattered", scattered)] {
            let stroke = Stroke {
                brush,
                points: vec![
                    StrokePoint::new(0.0, 0.0, 1.0),
                    StrokePoint::new(80.0, 0.0, 1.0),
                ],
            };
            let mut surface =
                rust_motion_raster::Surface::new(rust_motion_color::PixelFormat::RGBA8);
            let painted = rust_motion_paint::apply_stroke(&mut surface, &stroke, None, false);

            let (width, height) = stroke_extent(&stroke).expect("the stroke paints");

            assert!(
                width >= painted.width() && height >= painted.height(),
                "{name}: estimated {width}x{height}, painted {}x{}",
                painted.width(),
                painted.height()
            );
        }
    }
}
