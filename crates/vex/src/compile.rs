//! HIR-to-LIR compiler.
//!
//! Compilation validates the HIR, assigns stable table indices in node preorder, flattens groups
//! into `PushLayer`/`PopLayer` command scopes and resolves every animation track to a typed LIR
//! target. It is deterministic: the same HIR always produces the same LIR and binary bytes.

use crate::error::{Diagnostic, ErrorCode};
use crate::hir::{
    Animation, Channel, Fill, Geometry, GroupNode, Keyframe, KeyframeValue, Node, PathCommand,
    Scene, ShapeNode, Stroke, Transform,
};
use crate::lir::{Command, Layer, Lir, LirTrack, TrackTarget};
use crate::validate::validate_scene;

/// Compile a validated HIR scene into LIR.
pub fn compile_scene(scene: &Scene) -> Result<Lir, Vec<Diagnostic>> {
    let diagnostics = validate_scene(scene);
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    lower(scene).map_err(|diagnostic| vec![diagnostic])
}

struct Bindings<'a> {
    nodes: std::collections::HashMap<String, NodeBinding>,
    animations: &'a [Animation],
}

#[derive(Clone, Copy)]
struct NodeBinding {
    layer: u32,
    transform: u32,
    fill: Option<u32>,
    stroke: Option<u32>,
}

fn lower(scene: &Scene) -> Result<Lir, Diagnostic> {
    let mut lir = Lir {
        width: scene.width,
        height: scene.height,
        fps: scene.fps.normalized(),
        duration_frames: scene.duration_frames,
        background: scene.background,
        transforms: Vec::new(),
        layers: Vec::new(),
        geometries: Vec::new(),
        fills: Vec::new(),
        strokes: Vec::new(),
        commands: Vec::new(),
        tracks: Vec::new(),
    };
    let mut bindings = Bindings {
        nodes: std::collections::HashMap::new(),
        animations: &scene.animations,
    };
    for node in &scene.nodes {
        lower_node(node, &mut lir, &mut bindings)?;
    }
    lower_animations(&mut lir, &bindings)?;
    Ok(lir)
}

fn lower_node(node: &Node, lir: &mut Lir, bindings: &mut Bindings<'_>) -> Result<(), Diagnostic> {
    let id = node.id().to_owned();
    let transform_index = lir.transforms.len() as u32;
    lir.transforms.push(normalize_transform(node.transform()));
    let layer_index = lir.layers.len() as u32;
    lir.layers.push(Layer {
        label: id.clone(),
        transform: transform_index,
        opacity: normalize_f32(node.opacity()),
    });
    lir.commands.push(Command::PushLayer { layer: layer_index });

    match node {
        Node::Group(GroupNode { children, .. }) => {
            bindings.nodes.insert(
                id,
                NodeBinding {
                    layer: layer_index,
                    transform: transform_index,
                    fill: None,
                    stroke: None,
                },
            );
            for child in children {
                lower_node(child, lir, bindings)?;
            }
        }
        Node::Shape(ShapeNode {
            geometry,
            fill,
            stroke,
            ..
        }) => {
            let geometry_index = lir.geometries.len() as u32;
            lir.geometries.push(normalize_geometry(geometry));
            let fill_index = fill.as_ref().map(|fill| {
                let index = lir.fills.len() as u32;
                lir.fills.push(normalize_fill(fill));
                index
            });
            let stroke_index = stroke.as_ref().map(|stroke| {
                let index = lir.strokes.len() as u32;
                lir.strokes.push(normalize_stroke(stroke));
                index
            });
            lir.commands.push(Command::Draw {
                geometry: geometry_index,
                fill: fill_index,
                stroke: stroke_index,
            });
            bindings.nodes.insert(
                id,
                NodeBinding {
                    layer: layer_index,
                    transform: transform_index,
                    fill: fill_index,
                    stroke: stroke_index,
                },
            );
        }
    }
    lir.commands.push(Command::PopLayer);
    Ok(())
}

fn lower_animations(lir: &mut Lir, bindings: &Bindings<'_>) -> Result<(), Diagnostic> {
    for animation in bindings.animations {
        let Some(node) = bindings.nodes.get(&animation.target) else {
            return Err(Diagnostic::new(
                ErrorCode::ValidateUnknownTarget,
                format!("animation targets unknown node '{}'", animation.target),
            )
            .with_hint("declare the node before compiling its animation"));
        };
        for track in &animation.tracks {
            let index = match track.channel {
                Channel::Opacity => node.layer,
                Channel::TranslateX
                | Channel::TranslateY
                | Channel::ScaleX
                | Channel::ScaleY
                | Channel::Rotate => node.transform,
                Channel::FillColor => node.fill.ok_or_else(|| {
                    Diagnostic::new(
                        ErrorCode::ValidateAnimation,
                        format!(
                            "fill_color track targets '{}', which has no fill",
                            animation.target
                        ),
                    )
                })?,
                Channel::StrokeColor | Channel::StrokeWidth => node.stroke.ok_or_else(|| {
                    Diagnostic::new(
                        ErrorCode::ValidateAnimation,
                        format!(
                            "{} track targets '{}', which has no stroke",
                            track.channel.as_str(),
                            animation.target
                        ),
                    )
                })?,
            };
            let target = target_for(track.channel, index);
            lir.tracks.push(LirTrack {
                target,
                keyframes: track.keyframes.iter().map(normalize_keyframe).collect(),
            });
        }
    }
    Ok(())
}

fn target_for(channel: Channel, index: u32) -> TrackTarget {
    TrackTarget::from_channel(channel, index)
}

fn normalize_keyframe(keyframe: &Keyframe) -> Keyframe {
    Keyframe {
        frame: keyframe.frame,
        value: match keyframe.value {
            KeyframeValue::Scalar(value) => KeyframeValue::Scalar(normalize_f32(value)),
            KeyframeValue::Color(color) => KeyframeValue::Color(color),
        },
        easing: keyframe.easing,
    }
}

fn normalize_f32(value: f32) -> f32 {
    if value == 0.0 {
        0.0
    } else {
        value
    }
}

fn normalize_transform(transform: &Transform) -> Transform {
    Transform {
        translate_x: normalize_f32(transform.translate_x),
        translate_y: normalize_f32(transform.translate_y),
        scale_x: normalize_f32(transform.scale_x),
        scale_y: normalize_f32(transform.scale_y),
        rotate: normalize_f32(transform.rotate),
        origin_x: normalize_f32(transform.origin_x),
        origin_y: normalize_f32(transform.origin_y),
    }
}

fn normalize_geometry(geometry: &Geometry) -> Geometry {
    match geometry {
        Geometry::Rect(rect) => Geometry::Rect(crate::hir::RectGeometry {
            x: normalize_f32(rect.x),
            y: normalize_f32(rect.y),
            width: normalize_f32(rect.width),
            height: normalize_f32(rect.height),
            corner_radii: [
                normalize_f32(rect.corner_radii[0]),
                normalize_f32(rect.corner_radii[1]),
                normalize_f32(rect.corner_radii[2]),
                normalize_f32(rect.corner_radii[3]),
            ],
        }),
        Geometry::Circle(circle) => Geometry::Circle(crate::hir::CircleGeometry {
            cx: normalize_f32(circle.cx),
            cy: normalize_f32(circle.cy),
            radius: normalize_f32(circle.radius),
        }),
        Geometry::Ellipse(ellipse) => Geometry::Ellipse(crate::hir::EllipseGeometry {
            cx: normalize_f32(ellipse.cx),
            cy: normalize_f32(ellipse.cy),
            rx: normalize_f32(ellipse.rx),
            ry: normalize_f32(ellipse.ry),
        }),
        Geometry::Path(path) => Geometry::Path(crate::hir::PathGeometry {
            commands: path
                .commands
                .iter()
                .map(|command| match *command {
                    PathCommand::Move { x, y } => PathCommand::Move {
                        x: normalize_f32(x),
                        y: normalize_f32(y),
                    },
                    PathCommand::Line { x, y } => PathCommand::Line {
                        x: normalize_f32(x),
                        y: normalize_f32(y),
                    },
                    PathCommand::Quad { cx, cy, x, y } => PathCommand::Quad {
                        cx: normalize_f32(cx),
                        cy: normalize_f32(cy),
                        x: normalize_f32(x),
                        y: normalize_f32(y),
                    },
                    PathCommand::Cubic {
                        c1x,
                        c1y,
                        c2x,
                        c2y,
                        x,
                        y,
                    } => PathCommand::Cubic {
                        c1x: normalize_f32(c1x),
                        c1y: normalize_f32(c1y),
                        c2x: normalize_f32(c2x),
                        c2y: normalize_f32(c2y),
                        x: normalize_f32(x),
                        y: normalize_f32(y),
                    },
                    PathCommand::Close => PathCommand::Close,
                })
                .collect(),
        }),
    }
}

fn normalize_fill(fill: &Fill) -> Fill {
    fill.clone()
}

fn normalize_stroke(stroke: &Stroke) -> Stroke {
    Stroke {
        color: stroke.color,
        width: normalize_f32(stroke.width),
        cap: stroke.cap,
        join: stroke.join,
        miter_limit: normalize_f32(stroke.miter_limit),
        dash: stroke
            .dash
            .iter()
            .map(|value| normalize_f32(*value))
            .collect(),
        dash_offset: normalize_f32(stroke.dash_offset),
    }
}
