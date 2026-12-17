//! Canonical VEX DSL formatter.
//!
//! `format_scene` has one output for each valid HIR scene: fixed statement order, two-space
//! indentation, lowercase colours, shortest round-tripping numbers, omitted default transform
//! properties and explicit scene header fields. Comments and original whitespace are not stored in
//! the HIR and are not preserved.

use crate::hir::{
    Animation, Easing, Fill, Geometry, KeyframeValue, Node, PathCommand, Scene, Stroke, Transform,
};
use std::fmt::Write;

/// Format a scene as canonical VEX DSL ending with a newline.
pub fn format_scene(scene: &Scene) -> String {
    let mut output = String::new();
    let mut writer = Writer {
        output: &mut output,
    };
    writer.scene(scene);
    output
}

struct Writer<'a> {
    output: &'a mut String,
}

impl Writer<'_> {
    fn indent(&mut self, depth: usize) {
        for _ in 0..depth {
            self.output.push_str("  ");
        }
    }

    fn line(&mut self, depth: usize, text: &str) {
        self.indent(depth);
        self.output.push_str(text);
        self.output.push('\n');
    }

    fn scene(&mut self, scene: &Scene) {
        let fps = if scene.fps.den == 1 {
            format!("{}", scene.fps.num)
        } else {
            format!("{}/{}", scene.fps.num, scene.fps.den)
        };
        let _ = writeln!(
            self.output,
            "scene {}x{} fps {} frames {} {{",
            scene.width, scene.height, fps, scene.duration_frames
        );
        self.line(1, &format!("background {};", scene.background));
        for node in &scene.nodes {
            self.output.push('\n');
            self.node(node, 1);
        }
        for animation in &scene.animations {
            self.output.push('\n');
            self.animation(animation);
        }
        self.output.push_str("}\n");
    }

    fn node(&mut self, node: &Node, depth: usize) {
        match node {
            Node::Group(group) => {
                self.line(depth, &format!("group {} {{", group.id));
                let mut wrote_any = false;
                wrote_any |= self.transform_and_opacity(&group.transform, group.opacity, depth + 1);
                if !group.children.is_empty() {
                    if wrote_any {
                        self.output.push('\n');
                    }
                    for (index, child) in group.children.iter().enumerate() {
                        if index > 0 {
                            self.output.push('\n');
                        }
                        self.node(child, depth + 1);
                    }
                }
                self.line(depth, "}");
            }
            Node::Shape(shape) => {
                let kind = match &shape.geometry {
                    Geometry::Rect(_) => "rect",
                    Geometry::Circle(_) => "circle",
                    Geometry::Ellipse(_) => "ellipse",
                    Geometry::Path(_) => "path",
                };
                self.line(depth, &format!("{kind} {} {{", shape.id));
                self.transform_and_opacity(&shape.transform, shape.opacity, depth + 1);
                self.geometry(&shape.geometry, depth + 1);
                if let Some(fill) = &shape.fill {
                    self.fill(fill, depth + 1);
                }
                if let Some(stroke) = &shape.stroke {
                    self.stroke(stroke, depth + 1);
                }
                self.line(depth, "}");
            }
        }
    }

    fn transform_and_opacity(&mut self, transform: &Transform, opacity: f32, depth: usize) -> bool {
        let mut wrote = false;
        if !near_zero(transform.translate_x) || !near_zero(transform.translate_y) {
            self.line(
                depth,
                &format!(
                    "translate {} {};",
                    format_number(transform.translate_x),
                    format_number(transform.translate_y)
                ),
            );
            wrote = true;
        }
        if transform.scale_x != 1.0 || transform.scale_y != 1.0 {
            self.line(
                depth,
                &format!(
                    "scale {} {};",
                    format_number(transform.scale_x),
                    format_number(transform.scale_y)
                ),
            );
            wrote = true;
        }
        if !near_zero(transform.rotate) {
            self.line(
                depth,
                &format!("rotate {};", format_number(transform.rotate)),
            );
            wrote = true;
        }
        if !near_zero(transform.origin_x) || !near_zero(transform.origin_y) {
            self.line(
                depth,
                &format!(
                    "origin {} {};",
                    format_number(transform.origin_x),
                    format_number(transform.origin_y)
                ),
            );
            wrote = true;
        }
        if opacity != 1.0 {
            self.line(depth, &format!("opacity {};", format_number(opacity)));
            wrote = true;
        }
        wrote
    }

    fn geometry(&mut self, geometry: &Geometry, depth: usize) {
        match geometry {
            Geometry::Rect(rect) => {
                self.line(depth, &format!("x {};", format_number(rect.x)));
                self.line(depth, &format!("y {};", format_number(rect.y)));
                self.line(depth, &format!("width {};", format_number(rect.width)));
                self.line(depth, &format!("height {};", format_number(rect.height)));
                let [tl, tr, br, bl] = rect.corner_radii;
                if tl == tr && tr == br && br == bl {
                    self.line(depth, &format!("radius {};", format_number(tl)));
                } else {
                    self.line(
                        depth,
                        &format!(
                            "radius {} {} {} {};",
                            format_number(tl),
                            format_number(tr),
                            format_number(br),
                            format_number(bl)
                        ),
                    );
                }
            }
            Geometry::Circle(circle) => {
                self.line(
                    depth,
                    &format!(
                        "center {} {};",
                        format_number(circle.cx),
                        format_number(circle.cy)
                    ),
                );
                self.line(depth, &format!("radius {};", format_number(circle.radius)));
            }
            Geometry::Ellipse(ellipse) => {
                self.line(
                    depth,
                    &format!(
                        "center {} {};",
                        format_number(ellipse.cx),
                        format_number(ellipse.cy)
                    ),
                );
                self.line(depth, &format!("rx {};", format_number(ellipse.rx)));
                self.line(depth, &format!("ry {};", format_number(ellipse.ry)));
            }
            Geometry::Path(path) => {
                for command in &path.commands {
                    self.path_command(command, depth);
                }
            }
        }
    }

    fn path_command(&mut self, command: &PathCommand, depth: usize) {
        let text = match command {
            PathCommand::Move { x, y } => {
                format!("move {} {};", format_number(*x), format_number(*y))
            }
            PathCommand::Line { x, y } => {
                format!("line {} {};", format_number(*x), format_number(*y))
            }
            PathCommand::Quad { cx, cy, x, y } => format!(
                "quad {} {} {} {};",
                format_number(*cx),
                format_number(*cy),
                format_number(*x),
                format_number(*y)
            ),
            PathCommand::Cubic {
                c1x,
                c1y,
                c2x,
                c2y,
                x,
                y,
            } => format!(
                "cubic {} {} {} {} {} {};",
                format_number(*c1x),
                format_number(*c1y),
                format_number(*c2x),
                format_number(*c2y),
                format_number(*x),
                format_number(*y)
            ),
            PathCommand::Close => "close;".to_owned(),
        };
        self.line(depth, &text);
    }

    fn fill(&mut self, fill: &Fill, depth: usize) {
        self.line(
            depth,
            &format!("fill {} {};", fill.color, fill.rule.as_str()),
        );
    }

    fn stroke(&mut self, stroke: &Stroke, depth: usize) {
        let mut line = format!(
            "stroke {} width {} cap {} join {} miter {}",
            stroke.color,
            format_number(stroke.width),
            stroke.cap.as_str(),
            stroke.join.as_str(),
            format_number(stroke.miter_limit)
        );
        if !stroke.dash.is_empty() {
            line.push_str(" dash");
            for value in &stroke.dash {
                let _ = write!(line, " {}", format_number(*value));
            }
        }
        if !near_zero(stroke.dash_offset) {
            let _ = write!(line, " dash_offset {}", format_number(stroke.dash_offset));
        }
        line.push(';');
        self.line(depth, &line);
    }

    fn animation(&mut self, animation: &Animation) {
        self.line(1, &format!("animate {} {{", animation.target));
        for (index, track) in animation.tracks.iter().enumerate() {
            if index > 0 {
                self.output.push('\n');
            }
            self.line(2, &format!("{} {{", track.channel.as_str()));
            for keyframe in &track.keyframes {
                let value = match &keyframe.value {
                    KeyframeValue::Scalar(value) => format_number(*value),
                    KeyframeValue::Color(color) => color.to_hex(),
                };
                let easing = if keyframe.easing == Easing::Linear {
                    String::new()
                } else {
                    format!(" {}", keyframe.easing.as_str())
                };
                self.line(
                    3,
                    &format!("keyframe {} = {}{};", keyframe.frame, value, easing),
                );
            }
            self.line(2, "}");
        }
        self.line(1, "}");
    }
}

/// Canonical number formatting shared with tests: finite `f32`, with `-0.0` normalised to `0`.
pub(crate) fn format_number(value: f32) -> String {
    let value = if value == 0.0 { 0.0 } else { value };
    format!("{value}")
}

fn near_zero(value: f32) -> bool {
    value == 0.0
}
