//! Splits painter-ordered nodes so that every 3D viewport a GPU executor can draw on its
//! own gets its own pass.
//!
//! A viewport is taken out of the groups around it when drawing the parts one after the
//! other gives the same picture as drawing them together: groups and null objects pass
//! their transform and opacity down, and a normal-blend layer without clip, mask, filters
//! or shadow can be split when it is opaque, or when the viewport is all it draws.
//! Viewports under a rotation, skew or flip stay where they are.
//!
//! What follows a viewport is composited source-over from surfaces of its own, so a scene
//! in which it has a blend mode is not split at all.

use crate::scene::{BlendMode, SceneNode};
use crate::scene3d::frame::{place_viewport, Placement3D};
use crate::scene3d::Scene3D;
use std::borrow::Cow;
use tiny_skia::Transform;

/// A run of the painter order.
// Short-lived, one per top-level node; boxing the node would only add an allocation.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub(crate) enum Segment<'a> {
    /// Content drawn the usual way.
    Node(Cow<'a, SceneNode>),
    /// One 3D viewport, composited source-over with `opacity`.
    Scene3D {
        scene: &'a Scene3D,
        placement: Placement3D,
        opacity: f32,
    },
}

/// The segments of `nodes` on a canvas, or `None` if nothing in them is split off.
pub(crate) fn split_scene3d(
    nodes: &[SceneNode],
    canvas_width: u32,
    canvas_height: u32,
) -> Option<Vec<Segment<'_>>> {
    let canvas = [canvas_width, canvas_height];
    let (segments, split) = split_nodes(nodes, Transform::identity(), 1.0, canvas);
    let loses_blending = segments
        .iter()
        .skip_while(|segment| !matches!(segment, Segment::Scene3D { .. }))
        .any(|segment| matches!(segment, Segment::Node(node) if blends_with_backdrop(node)));
    (split && !loses_blending).then_some(segments)
}

/// Whether `node` mixes with the content below it other than by source-over.
fn blends_with_backdrop(node: &SceneNode) -> bool {
    match node {
        SceneNode::Group { children, .. } | SceneNode::NullObject { children, .. } => {
            children.iter().any(blends_with_backdrop)
        }
        // An opaque layer without compositing features draws straight through.
        SceneNode::Layer {
            opacity,
            blend_mode: BlendMode::Normal,
            clip: None,
            mask: None,
            filters,
            shadow: None,
            children,
            ..
        } if filters.is_empty() && (opacity - 1.0).abs() <= f32::EPSILON => {
            children.iter().any(blends_with_backdrop)
        }
        SceneNode::Layer { blend_mode, .. } => {
            !matches!(blend_mode, BlendMode::Normal | BlendMode::PassThrough)
        }
        _ => false,
    }
}

/// Split each node, and report whether any of them was.
fn split_nodes<'a>(
    nodes: &'a [SceneNode],
    transform: Transform,
    opacity: f32,
    canvas: [u32; 2],
) -> (Vec<Segment<'a>>, bool) {
    let mut segments = Vec::with_capacity(nodes.len());
    let mut split = false;
    for node in nodes {
        match split_node(node, transform, opacity, canvas) {
            Some(parts) => {
                split = true;
                segments.extend(parts);
            }
            None => segments.push(Segment::Node(Cow::Borrowed(node))),
        }
    }
    (segments, split)
}

/// The parts of `node` drawn under `transform` and `opacity`, or `None` to keep it whole.
/// The rules mirror the CPU renderer's handling of the same nodes.
fn split_node<'a>(
    node: &'a SceneNode,
    transform: Transform,
    opacity: f32,
    canvas: [u32; 2],
) -> Option<Vec<Segment<'a>>> {
    match node {
        SceneNode::Scene3D {
            x,
            y,
            w,
            h,
            scene,
            opacity: node_opacity,
        } => {
            let effective = opacity * node_opacity;
            // Written so that NaN draws nothing, as on the CPU.
            if !(effective > 0.0 && *w > 0.0 && *h > 0.0) {
                return Some(Vec::new());
            }
            let placement = place_viewport(*x, *y, *w, *h, transform, canvas[0], canvas[1])?;
            Some(
                placement
                    .map(|placement| Segment::Scene3D {
                        scene,
                        placement,
                        opacity: effective.min(1.0),
                    })
                    .into_iter()
                    .collect(),
            )
        }
        SceneNode::Group {
            transform: group_transform,
            opacity: group_opacity,
            children,
        }
        | SceneNode::NullObject {
            transform: group_transform,
            opacity: group_opacity,
            children,
            ..
        } => {
            let (parts, split) = split_nodes(
                children,
                transform.pre_concat(group_transform.to_tiny_skia()),
                opacity * group_opacity,
                canvas,
            );
            split.then(|| rewrap(node, parts))
        }
        SceneNode::Layer {
            opacity: layer_opacity,
            blend_mode: BlendMode::Normal,
            clip: None,
            mask: None,
            filters,
            shadow: None,
            children,
            ..
        } if filters.is_empty() && contains_scene3d(children) => {
            if !opacity.is_finite() || !layer_opacity.is_finite() {
                // The CPU renderer reports the error.
                return None;
            }
            if opacity <= 0.0 || *layer_opacity <= 0.0 {
                return Some(Vec::new());
            }
            let opaque = (opacity - 1.0).abs() <= f32::EPSILON
                && (*layer_opacity - 1.0).abs() <= f32::EPSILON;
            if opaque {
                let (parts, split) = split_nodes(children, transform, opacity, canvas);
                return split.then_some(parts);
            }
            // A composited layer draws its children at full opacity onto its own surface.
            let (mut parts, split) = split_nodes(children, transform, 1.0, canvas);
            let effective = (opacity * layer_opacity).clamp(0.0, 1.0);
            match parts.as_mut_slice() {
                [] if split => Some(parts),
                [Segment::Scene3D { opacity, .. }] => {
                    *opacity *= effective;
                    Some(parts)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Put the node content of `parts` back into copies of the group around them.
fn rewrap<'a>(group: &SceneNode, parts: Vec<Segment<'a>>) -> Vec<Segment<'a>> {
    let mut out = Vec::with_capacity(parts.len());
    let mut run = Vec::new();
    let flush = |run: &mut Vec<SceneNode>, out: &mut Vec<Segment<'a>>| {
        if run.is_empty() {
            return;
        }
        let children = std::mem::take(run);
        let wrapped = match group {
            SceneNode::Group {
                transform, opacity, ..
            } => SceneNode::Group {
                transform: *transform,
                opacity: *opacity,
                children,
            },
            SceneNode::NullObject {
                id,
                transform,
                opacity,
                ..
            } => SceneNode::NullObject {
                id: id.clone(),
                transform: *transform,
                opacity: *opacity,
                children,
            },
            _ => unreachable!("only groups and null objects are rewrapped"),
        };
        out.push(Segment::Node(Cow::Owned(wrapped)));
    };
    for part in parts {
        match part {
            Segment::Node(node) => run.push(node.into_owned()),
            viewport @ Segment::Scene3D { .. } => {
                flush(&mut run, &mut out);
                out.push(viewport);
            }
        }
    }
    flush(&mut run, &mut out);
    out
}

fn contains_scene3d(nodes: &[SceneNode]) -> bool {
    nodes.iter().any(|node| match node {
        SceneNode::Scene3D { .. } => true,
        SceneNode::Group { children, .. }
        | SceneNode::NullObject { children, .. }
        | SceneNode::Layer { children, .. } => contains_scene3d(children),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Color, Transform2D};

    fn viewport(x: f32, opacity: f32) -> SceneNode {
        SceneNode::Scene3D {
            x,
            y: 0.0,
            w: 16.0,
            h: 8.0,
            scene: Box::new(Scene3D::new()),
            opacity,
        }
    }

    fn rect() -> SceneNode {
        SceneNode::Rect {
            x: 0.0,
            y: 0.0,
            w: 4.0,
            h: 4.0,
            fill: Color::WHITE,
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        }
    }

    fn group(tx: f32, opacity: f32, children: Vec<SceneNode>) -> SceneNode {
        SceneNode::Group {
            transform: Transform2D::translate(tx, 0.0),
            opacity,
            children,
        }
    }

    fn layer(opacity: f32, children: Vec<SceneNode>) -> SceneNode {
        SceneNode::Layer {
            opacity,
            blend_mode: BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: Default::default(),
            filters: Vec::new(),
            shadow: None,
            children,
        }
    }

    /// `n` for node content, `[x, opacity]` for a viewport.
    fn describe(nodes: &[SceneNode]) -> Option<Vec<String>> {
        split_scene3d(nodes, 64, 64).map(|segments| {
            segments
                .iter()
                .map(|segment| match segment {
                    Segment::Node(_) => "n".to_string(),
                    Segment::Scene3D {
                        placement, opacity, ..
                    } => format!("[{}, {opacity}]", placement.origin[0]),
                })
                .collect()
        })
    }

    #[test]
    fn scenes_without_3d_are_left_alone() {
        assert_eq!(describe(&[rect(), group(1.0, 0.5, vec![rect()])]), None);
        assert_eq!(describe(&[layer(0.5, vec![rect()])]), None);
    }

    #[test]
    fn a_viewport_leaves_its_group_with_the_group_transform_and_opacity() {
        let nodes = [group(8.0, 0.5, vec![rect(), viewport(2.0, 0.5), rect()])];
        assert_eq!(
            describe(&nodes),
            Some(vec!["n".into(), "[10, 0.25]".into(), "n".into()])
        );
        let segments = split_scene3d(&nodes, 64, 64).expect("split");
        let Segment::Node(node) = &segments[0] else {
            panic!("content first");
        };
        assert_eq!(node.as_ref(), &group(8.0, 0.5, vec![rect()]));
    }

    /// The CPU renderer applies the innermost group first: translate(40, 0) of scale(2) of
    /// translate(4, 0) puts x = 2 at 40 + 2 * (4 + 2).
    #[test]
    fn a_viewport_leaves_nested_groups_composed_as_the_cpu_draws_them() {
        let scaled = SceneNode::Group {
            transform: Transform2D::default().with_scale(2.0, 2.0),
            opacity: 1.0,
            children: vec![group(4.0, 1.0, vec![viewport(2.0, 1.0)])],
        };
        assert_eq!(
            describe(&[group(40.0, 1.0, vec![scaled])]),
            Some(vec!["[52, 1]".into()])
        );
    }

    #[test]
    fn opaque_layers_split_but_translucent_ones_only_around_a_lone_viewport() {
        let both = vec![rect(), viewport(2.0, 1.0)];
        assert_eq!(
            describe(&[layer(1.0, both.clone())]),
            Some(vec!["n".into(), "[2, 1]".into()])
        );
        assert_eq!(describe(&[layer(0.5, both)]), None);
        assert_eq!(
            describe(&[layer(0.5, vec![group(1.0, 1.0, vec![viewport(2.0, 0.5)])])]),
            Some(vec!["[3, 0.25]".into()])
        );
    }

    #[test]
    fn content_that_blends_after_a_viewport_keeps_the_scene_whole() {
        let multiply = |children| SceneNode::Layer {
            opacity: 1.0,
            blend_mode: BlendMode::Multiply,
            clip: None,
            mask: None,
            mask_mode: Default::default(),
            filters: Vec::new(),
            shadow: None,
            children,
        };
        // Before the viewport it blends with what is already on the canvas.
        assert_eq!(
            describe(&[multiply(vec![rect()]), viewport(2.0, 1.0)]),
            Some(vec!["n".into(), "[2, 1]".into()])
        );
        let after = [
            multiply(vec![rect()]),
            group(0.0, 1.0, vec![multiply(vec![rect()])]),
            layer(1.0, vec![multiply(vec![rect()])]),
        ];
        for node in after {
            assert_eq!(describe(&[viewport(2.0, 1.0), node]), None);
        }
        // A translucent layer composites as a whole, and so do the blends inside it.
        let isolated = layer(0.5, vec![multiply(vec![rect()])]);
        assert_eq!(
            describe(&[viewport(2.0, 1.0), isolated]),
            Some(vec!["[2, 1]".into(), "n".into()])
        );
    }

    #[test]
    fn rotated_viewports_stay_in_place() {
        let rotated = SceneNode::Group {
            transform: Transform2D {
                rotate_deg: 30.0,
                ..Default::default()
            },
            opacity: 1.0,
            children: vec![viewport(2.0, 1.0)],
        };
        assert_eq!(describe(std::slice::from_ref(&rotated)), None);
        // It stays inside its group next to a viewport that leaves.
        assert_eq!(
            describe(&[group(0.0, 1.0, vec![rotated, viewport(4.0, 1.0)])]),
            Some(vec!["n".into(), "[4, 1]".into()])
        );
    }

    #[test]
    fn invisible_viewports_are_dropped() {
        let nodes = [viewport(100.0, 1.0), viewport(0.0, 0.0), rect()];
        assert_eq!(describe(&nodes), Some(vec!["n".into()]));
    }
}
