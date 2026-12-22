//! Semantic validation for HIR scenes and decoded LIR programs.
//!
//! Every rule in this module is also part of the v1 specification. The function returns all
//! diagnostics up to a small per-pass cap instead of failing on the first error, so a coding agent
//! can fix several issues in one edit. Validation never panics on hostile input.

use crate::error::{Diagnostic, ErrorCode, Span};
use crate::hir::{
    Animation, Channel, Fill, FrameRate, Geometry, GroupNode, Keyframe, KeyframeValue, Node,
    PathCommand, Scene, ShapeNode, Stroke, Transform, HIR_VERSION,
};
use crate::limits::{
    MAX_COMMANDS, MAX_DASH_VALUES, MAX_DEPTH, MAX_DIMENSION, MAX_DURATION_FRAMES,
    MAX_FPS_NUMERATOR_OR_DENOMINATOR, MAX_ID_LEN, MAX_KEYFRAMES, MAX_LAYERS, MAX_NODES,
    MAX_PATH_COMMANDS, MAX_TRACKS,
};
use crate::lir::{Command, Lir, TrackTarget};
use std::collections::{HashMap, HashSet};

const MAX_DIAGNOSTICS: usize = 100;

/// Source locations collected by the DSL parser while building the HIR.
///
/// The map is keyed by node id and animation channel, which are unique after the parser's
/// duplicate checks, so validation can attach accurate spans without putting source data in HIR.
#[derive(Clone, Debug, Default)]
pub(crate) struct SourceSpans {
    pub scene: Option<Span>,
    pub nodes: HashMap<String, Span>,
    pub animations: HashMap<String, Span>,
    pub tracks: HashMap<(String, Channel), Span>,
}

/// Validate a HIR scene, returning an empty vector when it is valid.
pub fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    validate_scene_with_spans(scene, None)
}

pub(crate) fn validate_scene_with_spans(
    scene: &Scene,
    spans: Option<&SourceSpans>,
) -> Vec<Diagnostic> {
    let mut validator = HirValidator {
        scene,
        spans,
        diagnostics: Vec::new(),
        seen_ids: HashSet::new(),
        bindings: HashMap::new(),
        node_count: 0,
        path_command_count: 0,
        dash_value_count: 0,
        limits_reported: false,
        seen_animation_targets: HashSet::new(),
    };
    validator.run();
    validator.diagnostics
}

struct HirValidator<'a> {
    scene: &'a Scene,
    spans: Option<&'a SourceSpans>,
    diagnostics: Vec<Diagnostic>,
    seen_ids: HashSet<String>,
    bindings: HashMap<String, NodeBinding>,
    node_count: usize,
    path_command_count: usize,
    dash_value_count: usize,
    limits_reported: bool,
    seen_animation_targets: HashSet<String>,
}

#[derive(Clone, Copy, Debug)]
enum NodeBinding {
    Group,
    Shape { fill: bool, stroke: bool },
}

impl HirValidator<'_> {
    fn push(&mut self, diagnostic: Diagnostic) {
        if self.diagnostics.len() < MAX_DIAGNOSTICS {
            self.diagnostics.push(diagnostic);
        }
    }

    fn span_scene(&self) -> Option<Span> {
        self.spans.and_then(|spans| spans.scene)
    }

    fn span_node(&self, id: &str) -> Option<Span> {
        self.spans.and_then(|spans| spans.nodes.get(id).copied())
    }

    fn span_animation(&self, target: &str) -> Option<Span> {
        self.spans
            .and_then(|spans| spans.animations.get(target).copied())
    }

    fn span_track(&self, target: &str, channel: Channel) -> Option<Span> {
        self.spans
            .and_then(|spans| spans.tracks.get(&(target.to_owned(), channel)).copied())
    }

    fn run(&mut self) {
        if self.scene.version != HIR_VERSION {
            self.push(
                Diagnostic::new(
                    ErrorCode::ValidateVersion,
                    format!(
                        "unsupported HIR version {}; expected {HIR_VERSION}",
                        self.scene.version
                    ),
                )
                .with_optional_span(self.span_scene())
                .with_hint("set \"version\" to 1"),
            );
        }
        validate_scene_dimensions(self.scene.width, self.scene.height, &mut |diag| {
            self.push(diag.with_optional_span(self.span_scene()));
        });
        validate_fps(self.scene.fps, &mut |diag| {
            self.push(diag.with_optional_span(self.span_scene()));
        });
        validate_duration(self.scene.duration_frames, &mut |diag| {
            self.push(diag.with_optional_span(self.span_scene()));
        });

        for node in &self.scene.nodes {
            self.visit_node(node, 0);
        }
        for animation in &self.scene.animations {
            self.visit_animation(animation);
        }
    }

    fn report_limit_once(&mut self, span: Option<Span>, message: impl Into<String>) {
        if !self.limits_reported {
            self.limits_reported = true;
            self.push(
                Diagnostic::new(ErrorCode::ValidateLimit, message)
                    .with_optional_span(span)
                    .with_hint("split the scene or use a smaller input"),
            );
        }
    }

    fn visit_node(&mut self, node: &Node, depth: usize) {
        let span = self.span_node(node.id());
        if self.node_count >= MAX_NODES {
            self.report_limit_once(span, format!("scene has more than {MAX_NODES} nodes"));
            return;
        }
        self.node_count += 1;

        let id = node.id();
        if !is_valid_id(id) {
            self.push(
                Diagnostic::new(
                    ErrorCode::ValidateId,
                    format!(
                        "invalid node id '{id}'; ids start with a letter or '_' and contain only ASCII letters, digits and '_' (maximum {MAX_ID_LEN} bytes)"
                    ),
                )
                .with_optional_span(span),
            );
        }
        if !self.seen_ids.insert(id.to_owned()) {
            self.push(
                Diagnostic::new(
                    ErrorCode::ValidateDuplicateId,
                    format!("duplicate node id '{id}'"),
                )
                .with_optional_span(span)
                .with_hint("every node id must be unique across the whole scene"),
            );
        }
        if depth > MAX_DEPTH {
            self.report_limit_once(
                span,
                format!("group nesting exceeds the maximum depth of {MAX_DEPTH}"),
            );
            return;
        }

        match node {
            Node::Group(GroupNode {
                id,
                transform,
                opacity,
                children,
            }) => {
                let span = self.span_node(id);
                self.bindings.insert(id.clone(), NodeBinding::Group);
                validate_transform(transform, &mut |diag| {
                    self.push(diag.with_optional_span(span));
                });
                validate_opacity(*opacity, &mut |diag| {
                    self.push(diag.with_optional_span(span));
                });
                if depth == MAX_DEPTH && !children.is_empty() {
                    self.report_limit_once(
                        span,
                        format!("group nesting exceeds the maximum depth of {MAX_DEPTH}"),
                    );
                    return;
                }
                for child in children {
                    self.visit_node(child, depth + 1);
                }
            }
            Node::Shape(ShapeNode {
                id,
                transform,
                opacity,
                geometry,
                fill,
                stroke,
            }) => {
                let span = self.span_node(id);
                self.bindings.insert(
                    id.clone(),
                    NodeBinding::Shape {
                        fill: fill.is_some(),
                        stroke: stroke.is_some(),
                    },
                );
                validate_transform(transform, &mut |diag| {
                    self.push(diag.with_optional_span(span));
                });
                validate_opacity(*opacity, &mut |diag| {
                    self.push(diag.with_optional_span(span));
                });
                if let Geometry::Path(path) = geometry {
                    let count = path.commands.len();
                    if self.path_command_count.saturating_add(count) > MAX_PATH_COMMANDS {
                        self.report_limit_once(
                            span,
                            format!("scene has more than {MAX_PATH_COMMANDS} path commands"),
                        );
                    } else {
                        self.path_command_count += count;
                    }
                }
                validate_geometry(geometry, &mut |diag| {
                    self.push(diag.with_optional_span(span));
                });
                if let Some(fill) = fill {
                    validate_fill(fill);
                }
                if let Some(stroke) = stroke {
                    if stroke.dash.len().is_multiple_of(2) {
                        if self.dash_value_count.saturating_add(stroke.dash.len()) > MAX_DASH_VALUES
                        {
                            self.report_limit_once(
                                span,
                                format!("scene has more than {MAX_DASH_VALUES} stroke dash values"),
                            );
                        } else {
                            self.dash_value_count += stroke.dash.len();
                        }
                    }
                    validate_stroke(stroke, &mut |diag| {
                        self.push(diag.with_optional_span(span));
                    });
                }
            }
        }
    }

    fn visit_animation(&mut self, animation: &Animation) {
        let target_span = self.span_animation(&animation.target);
        if !self.seen_animation_targets.insert(animation.target.clone()) {
            self.push(
                Diagnostic::new(
                    ErrorCode::ValidateDuplicateTrack,
                    format!("duplicate animate block for node '{}'", animation.target),
                )
                .with_optional_span(target_span)
                .with_hint("put all tracks for a node inside one animate block"),
            );
        }
        if animation.target.is_empty() {
            self.push(
                Diagnostic::new(
                    ErrorCode::ValidateUnknownTarget,
                    "animation target id cannot be empty",
                )
                .with_optional_span(target_span),
            );
        } else if !self.bindings.contains_key(&animation.target) {
            self.push(
                Diagnostic::new(
                    ErrorCode::ValidateUnknownTarget,
                    format!("animation targets unknown node '{}'", animation.target),
                )
                .with_optional_span(target_span)
                .with_hint("animate an id declared by a group or shape node"),
            );
        }
        if animation.tracks.is_empty() {
            self.push(
                Diagnostic::new(
                    ErrorCode::ValidateAnimation,
                    format!("animation for '{}' has no tracks", animation.target),
                )
                .with_optional_span(target_span),
            );
            return;
        }

        let binding = self.bindings.get(&animation.target).copied();
        let mut seen_channels = HashSet::new();
        for track in &animation.tracks {
            let track_span = self.span_track(&animation.target, track.channel);
            if !seen_channels.insert(track.channel) {
                self.push(
                    Diagnostic::new(
                        ErrorCode::ValidateDuplicateTrack,
                        format!(
                            "duplicate '{}' track for node '{}'",
                            track.channel.as_str(),
                            animation.target
                        ),
                    )
                    .with_optional_span(track_span)
                    .with_hint("combine all keyframes for a channel into one track"),
                );
            }
            if let Some(binding) = binding {
                let invalid = match (track.channel, binding) {
                    (Channel::FillColor, NodeBinding::Shape { fill: false, .. }) => {
                        Some("fill_color requires the target shape to have a fill")
                    }
                    (
                        Channel::StrokeColor | Channel::StrokeWidth,
                        NodeBinding::Shape { stroke: false, .. },
                    ) => Some("stroke animations require the target shape to have a stroke"),
                    (Channel::FillColor, NodeBinding::Group) => {
                        Some("fill_color can only target a shape with a fill")
                    }
                    (Channel::StrokeColor | Channel::StrokeWidth, NodeBinding::Group) => {
                        Some("stroke animations can only target a shape with a stroke")
                    }
                    _ => None,
                };
                if let Some(message) = invalid {
                    self.push(
                        Diagnostic::new(
                            ErrorCode::ValidateAnimation,
                            format!("{message} (node '{}')", animation.target),
                        )
                        .with_optional_span(track_span),
                    );
                }
            }
            if track.keyframes.is_empty() {
                self.push(
                    Diagnostic::new(
                        ErrorCode::ValidateAnimation,
                        format!(
                            "track '{}' for node '{}' has no keyframes",
                            track.channel.as_str(),
                            animation.target
                        ),
                    )
                    .with_optional_span(track_span),
                );
                continue;
            }
            validate_keyframes(
                track.channel,
                &track.keyframes,
                self.scene.duration_frames,
                &mut |diag| {
                    self.push(diag.with_optional_span(track_span));
                },
            );
        }
    }
}

/// Validate a decoded or programmatically built LIR.
pub fn validate_lir(lir: &Lir) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    {
        let push = &mut |diagnostic: Diagnostic| {
            if diagnostics.len() < MAX_DIAGNOSTICS {
                diagnostics.push(diagnostic);
            }
        };

        validate_scene_dimensions(lir.width, lir.height, push);
        validate_fps(lir.fps, push);
        validate_duration(lir.duration_frames, push);

        check_table_limit(lir.transforms.len(), MAX_NODES, "transform", push);
        check_table_limit(lir.layers.len(), MAX_LAYERS, "layer", push);
        check_table_limit(lir.geometries.len(), MAX_NODES, "geometry", push);
        check_table_limit(lir.fills.len(), MAX_NODES, "fill", push);
        check_table_limit(lir.strokes.len(), MAX_NODES, "stroke", push);
        check_table_limit(lir.commands.len(), MAX_COMMANDS, "command", push);
        check_table_limit(lir.tracks.len(), MAX_TRACKS, "track", push);

        for transform in &lir.transforms {
            validate_transform(transform, push);
        }

        let mut seen_labels = HashSet::new();
        for layer in &lir.layers {
            if !is_valid_id(&layer.label) {
                push(Diagnostic::new(
                    ErrorCode::ValidateId,
                    format!("invalid layer label '{}'", layer.label),
                ));
            }
            if !seen_labels.insert(layer.label.as_str()) {
                push(Diagnostic::new(
                    ErrorCode::ValidateDuplicateId,
                    format!("duplicate layer label '{}'", layer.label),
                ));
            }
            if layer.transform as usize >= lir.transforms.len() {
                push(Diagnostic::new(
                    ErrorCode::ValidateStructure,
                    format!(
                        "layer '{}' references transform {} but the transform table has {} entries",
                        layer.label,
                        layer.transform,
                        lir.transforms.len()
                    ),
                ));
            }
            validate_opacity(layer.opacity, push);
        }

        let mut path_count = 0usize;
        for geometry in &lir.geometries {
            if let Geometry::Path(path) = geometry {
                path_count = path_count.saturating_add(path.commands.len());
            }
            validate_geometry(geometry, push);
        }
        if path_count > MAX_PATH_COMMANDS {
            push(Diagnostic::new(
                ErrorCode::ValidateLimit,
                format!("scene has more than {MAX_PATH_COMMANDS} path commands"),
            ));
        }

        for fill in &lir.fills {
            validate_fill(fill);
        }
        let mut dash_count = 0usize;
        for stroke in &lir.strokes {
            dash_count = dash_count.saturating_add(stroke.dash.len());
            validate_stroke(stroke, push);
        }
        if dash_count > MAX_DASH_VALUES {
            push(Diagnostic::new(
                ErrorCode::ValidateLimit,
                format!("scene has more than {MAX_DASH_VALUES} stroke dash values"),
            ));
        }

        let mut stack_depth = 0usize;
        let mut drawn_path_commands = 0usize;
        let mut drawn_dash_values = 0usize;
        for (index, command) in lir.commands.iter().enumerate() {
            match *command {
                Command::PushLayer { layer } => {
                    if layer as usize >= lir.layers.len() {
                        push(Diagnostic::new(
                            ErrorCode::ValidateStructure,
                            format!(
                                "command {index}: PushLayer references layer {layer} but the layer table has {} entries",
                                lir.layers.len()
                            ),
                        ));
                    }
                    stack_depth = stack_depth.saturating_add(1);
                    // A shape inside the deepest allowed group opens one more scope.
                    if stack_depth > MAX_DEPTH + 1 {
                        push(Diagnostic::new(
                            ErrorCode::ValidateLimit,
                            format!(
                                "command stream nesting exceeds the maximum depth of {MAX_DEPTH}"
                            ),
                        ));
                    }
                }
                Command::Draw {
                    geometry,
                    fill,
                    stroke,
                } => {
                    if stack_depth == 0 {
                        push(Diagnostic::new(
                            ErrorCode::ValidateStructure,
                            format!("command {index}: Draw appears outside any PushLayer scope"),
                        ));
                    }
                    if geometry as usize >= lir.geometries.len() {
                        push(Diagnostic::new(
                            ErrorCode::ValidateStructure,
                            format!(
                                "command {index}: Draw references geometry {geometry} but the geometry table has {} entries",
                                lir.geometries.len()
                            ),
                        ));
                    }
                    if let Some(fill) = fill {
                        if fill as usize >= lir.fills.len() {
                            push(Diagnostic::new(
                                ErrorCode::ValidateStructure,
                                format!(
                                    "command {index}: Draw references fill {fill} but the fill table has {} entries",
                                    lir.fills.len()
                                ),
                            ));
                        }
                    }
                    if let Some(stroke) = stroke {
                        if stroke as usize >= lir.strokes.len() {
                            push(Diagnostic::new(
                                ErrorCode::ValidateStructure,
                                format!(
                                    "command {index}: Draw references stroke {stroke} but the stroke table has {} entries",
                                    lir.strokes.len()
                                ),
                            ));
                        }
                    }
                    if let Some(Geometry::Path(path)) = lir.geometries.get(geometry as usize) {
                        drawn_path_commands =
                            drawn_path_commands.saturating_add(path.commands.len());
                    }
                    if let Some(stroke) = stroke.and_then(|stroke| lir.strokes.get(stroke as usize))
                    {
                        drawn_dash_values = drawn_dash_values.saturating_add(stroke.dash.len());
                    }
                }
                Command::PopLayer => {
                    if stack_depth == 0 {
                        push(Diagnostic::new(
                            ErrorCode::ValidateStructure,
                            format!("command {index}: PopLayer has no matching PushLayer"),
                        ));
                    } else {
                        stack_depth -= 1;
                    }
                }
            }
        }
        if stack_depth != 0 {
            push(Diagnostic::new(
                ErrorCode::ValidateStructure,
                format!("command stream ends with {stack_depth} unclosed PushLayer scope(s)"),
            ));
        }
        // Frame evaluation copies the path and dashes of every draw, so repeated draws count.
        if drawn_path_commands > MAX_PATH_COMMANDS {
            push(Diagnostic::new(
                ErrorCode::ValidateLimit,
                format!("draw commands use more than {MAX_PATH_COMMANDS} path commands"),
            ));
        }
        if drawn_dash_values > MAX_DASH_VALUES {
            push(Diagnostic::new(
                ErrorCode::ValidateLimit,
                format!("draw commands use more than {MAX_DASH_VALUES} stroke dash values"),
            ));
        }

        let total_keyframes: usize = lir.tracks.iter().map(|track| track.keyframes.len()).sum();
        if total_keyframes > MAX_KEYFRAMES {
            push(Diagnostic::new(
                ErrorCode::ValidateLimit,
                format!("timeline has more than {MAX_KEYFRAMES} keyframes"),
            ));
        }
        let mut seen_targets = HashSet::new();
        for (track_index, track) in lir.tracks.iter().enumerate() {
            let target = track.target;
            if !seen_targets.insert(target) {
                push(Diagnostic::new(
                    ErrorCode::ValidateDuplicateTrack,
                    format!(
                        "track {track_index} duplicates the target {} index {}",
                        target.kind_name(),
                        target.index()
                    ),
                ));
            }
            let index = target.index() as usize;
            let in_range = match target {
                TrackTarget::LayerOpacity(_) => index < lir.layers.len(),
                TrackTarget::TransformTranslateX(_)
                | TrackTarget::TransformTranslateY(_)
                | TrackTarget::TransformScaleX(_)
                | TrackTarget::TransformScaleY(_)
                | TrackTarget::TransformRotate(_) => index < lir.transforms.len(),
                TrackTarget::FillColor(_) => index < lir.fills.len(),
                TrackTarget::StrokeColor(_) | TrackTarget::StrokeWidth(_) => {
                    index < lir.strokes.len()
                }
            };
            if !in_range {
                push(Diagnostic::new(
                    ErrorCode::ValidateStructure,
                    format!(
                        "track {track_index} ({} index {index}) is out of range",
                        target.kind_name()
                    ),
                ));
            }
            if track.keyframes.is_empty() {
                push(Diagnostic::new(
                    ErrorCode::ValidateAnimation,
                    format!("track {track_index} has no keyframes"),
                ));
                continue;
            }
            let mut previous_frame = None;
            for keyframe in &track.keyframes {
                if keyframe.frame >= lir.duration_frames {
                    push(Diagnostic::new(
                        ErrorCode::ValidateAnimation,
                        format!(
                            "track {track_index}: keyframe frame {} is outside duration {}",
                            keyframe.frame, lir.duration_frames
                        ),
                    ));
                }
                if let Some(previous) = previous_frame {
                    if keyframe.frame <= previous {
                        push(Diagnostic::new(
                            ErrorCode::ValidateAnimation,
                            format!(
                                "track {track_index}: keyframe frames must be strictly increasing ({} follows {previous})",
                                keyframe.frame
                            ),
                        ));
                    }
                }
                previous_frame = Some(keyframe.frame);
                validate_lir_keyframe_value(
                    target,
                    &keyframe.value,
                    track_index,
                    keyframe.frame,
                    push,
                );
            }
        }
    }
    diagnostics
}

fn check_table_limit(len: usize, limit: usize, name: &str, push: &mut impl FnMut(Diagnostic)) {
    if len > limit {
        push(Diagnostic::new(
            ErrorCode::ValidateLimit,
            format!("{name} table has {len} entries; the v1 limit is {limit}"),
        ));
    }
}

/// Validate scene width and height for HIR and LIR.
pub(crate) fn validate_scene_dimensions(
    width: u32,
    height: u32,
    push: &mut impl FnMut(Diagnostic),
) {
    for (name, value) in [("width", width), ("height", height)] {
        if value == 0 || value > MAX_DIMENSION {
            push(
                Diagnostic::new(
                    ErrorCode::ValidateDimensions,
                    format!(
                        "scene {name} {value} is outside the allowed range 1..={MAX_DIMENSION}"
                    ),
                )
                .with_hint("use a positive pixel dimension within the v1 limit"),
            );
        }
    }
}

pub(crate) fn validate_fps(fps: FrameRate, push: &mut impl FnMut(Diagnostic)) {
    let invalid_parts = fps.num == 0
        || fps.den == 0
        || fps.num > MAX_FPS_NUMERATOR_OR_DENOMINATOR
        || fps.den > MAX_FPS_NUMERATOR_OR_DENOMINATOR;
    let value = fps.as_f64();
    let reduced = !invalid_parts && gcd(fps.num, fps.den) == 1;
    if invalid_parts || !reduced || !(0.001..=1000.0).contains(&value) {
        let detail = if !invalid_parts && !reduced {
            "frame rate must be in lowest terms (for example 30/1 instead of 60/2)"
        } else {
            "numerator and denominator must be positive integers up to the limit with a value between 0.001 and 1000"
        };
        push(
            Diagnostic::new(
                ErrorCode::ValidateFps,
                format!("invalid frame rate {}/{}: {detail}", fps.num, fps.den),
            )
            .with_hint("write the rate as a reduced rational such as 30/1 or 30000/1001"),
        );
    }
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    a.max(1)
}

pub(crate) fn validate_duration(duration_frames: u32, push: &mut impl FnMut(Diagnostic)) {
    if duration_frames == 0 || duration_frames > MAX_DURATION_FRAMES {
        push(Diagnostic::new(
            ErrorCode::ValidateDuration,
            format!(
                "duration_frames {duration_frames} is outside the allowed range 1..={MAX_DURATION_FRAMES}"
            ),
        ));
    }
}

pub(crate) fn validate_transform(transform: &Transform, push: &mut impl FnMut(Diagnostic)) {
    let fields = [
        ("translate_x", transform.translate_x),
        ("translate_y", transform.translate_y),
        ("scale_x", transform.scale_x),
        ("scale_y", transform.scale_y),
        ("rotate", transform.rotate),
        ("origin_x", transform.origin_x),
        ("origin_y", transform.origin_y),
    ];
    for (name, value) in fields {
        if !value.is_finite() {
            push(
                Diagnostic::new(
                    ErrorCode::ValidateNumber,
                    format!("transform.{name} must be finite"),
                )
                .with_hint("omit the attribute to use its default"),
            );
        }
    }
}

pub(crate) fn validate_opacity(opacity: f32, push: &mut impl FnMut(Diagnostic)) {
    if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
        push(
            Diagnostic::new(
                ErrorCode::ValidateNumber,
                format!("opacity {opacity} must be a finite number between 0 and 1"),
            )
            .with_hint("use 0 for transparent and 1 for opaque"),
        );
    }
}

pub(crate) fn validate_fill(_fill: &Fill) {
    // Colour is a fixed RGBA8 type and FillRule is a closed enum, so every typed Fill value is
    // valid. This entry point stays explicit for future paint kinds.
}

pub(crate) fn validate_stroke(stroke: &Stroke, push: &mut impl FnMut(Diagnostic)) {
    if !stroke.width.is_finite() || stroke.width <= 0.0 {
        push(
            Diagnostic::new(
                ErrorCode::ValidatePaint,
                format!(
                    "stroke width {} must be a finite number greater than 0",
                    stroke.width
                ),
            )
            .with_hint("omit the stroke or use a positive width"),
        );
    }
    if !stroke.miter_limit.is_finite() || stroke.miter_limit < 1.0 {
        push(Diagnostic::new(
            ErrorCode::ValidatePaint,
            format!(
                "stroke miter_limit {} must be a finite number greater than or equal to 1",
                stroke.miter_limit
            ),
        ));
    }
    if !stroke.dash_offset.is_finite() {
        push(Diagnostic::new(
            ErrorCode::ValidatePaint,
            "stroke dash_offset must be finite",
        ));
    }
    if !stroke.dash.len().is_multiple_of(2) {
        push(
            Diagnostic::new(
                ErrorCode::ValidatePaint,
                format!(
                    "stroke dash has {} values; dash arrays need alternating on/off pairs",
                    stroke.dash.len()
                ),
            )
            .with_hint("provide an even number of dash lengths, or omit dash for a solid stroke"),
        );
    }
    for (index, value) in stroke.dash.iter().enumerate() {
        if !value.is_finite() || *value <= 0.0 {
            push(Diagnostic::new(
                ErrorCode::ValidatePaint,
                format!("stroke dash value {index} ({value}) must be finite and greater than 0"),
            ));
        }
    }
}

pub(crate) fn validate_geometry(geometry: &Geometry, push: &mut impl FnMut(Diagnostic)) {
    match geometry {
        Geometry::Rect(rect) => {
            for (name, value) in [
                ("x", rect.x),
                ("y", rect.y),
                ("width", rect.width),
                ("height", rect.height),
            ] {
                if !value.is_finite() {
                    push(Diagnostic::new(
                        ErrorCode::ValidateNumber,
                        format!("rect.{name} must be finite"),
                    ));
                }
            }
            if !rect.width.is_finite() || rect.width <= 0.0 {
                push(Diagnostic::new(
                    ErrorCode::ValidateGeometry,
                    format!("rect width {} must be greater than 0", rect.width),
                ));
            }
            if !rect.height.is_finite() || rect.height <= 0.0 {
                push(Diagnostic::new(
                    ErrorCode::ValidateGeometry,
                    format!("rect height {} must be greater than 0", rect.height),
                ));
            }
            let limit = (rect.width.min(rect.height) / 2.0).max(0.0);
            for (index, radius) in rect.corner_radii.iter().enumerate() {
                if !radius.is_finite() {
                    push(Diagnostic::new(
                        ErrorCode::ValidateNumber,
                        format!("rect corner radius {index} must be finite"),
                    ));
                } else if *radius < 0.0 || *radius > limit {
                    push(Diagnostic::new(
                        ErrorCode::ValidateGeometry,
                        format!(
                            "rect corner radius {index} ({radius}) must be between 0 and half the smaller side ({limit})"
                        ),
                    ));
                }
            }
        }
        Geometry::Circle(circle) => {
            for (name, value) in [
                ("cx", circle.cx),
                ("cy", circle.cy),
                ("radius", circle.radius),
            ] {
                if !value.is_finite() {
                    push(Diagnostic::new(
                        ErrorCode::ValidateNumber,
                        format!("circle.{name} must be finite"),
                    ));
                }
            }
            if !circle.radius.is_finite() || circle.radius <= 0.0 {
                push(Diagnostic::new(
                    ErrorCode::ValidateGeometry,
                    format!("circle radius {} must be greater than 0", circle.radius),
                ));
            }
        }
        Geometry::Ellipse(ellipse) => {
            for (name, value) in [
                ("cx", ellipse.cx),
                ("cy", ellipse.cy),
                ("rx", ellipse.rx),
                ("ry", ellipse.ry),
            ] {
                if !value.is_finite() {
                    push(Diagnostic::new(
                        ErrorCode::ValidateNumber,
                        format!("ellipse.{name} must be finite"),
                    ));
                }
            }
            for (name, value) in [("rx", ellipse.rx), ("ry", ellipse.ry)] {
                if !value.is_finite() || value <= 0.0 {
                    push(Diagnostic::new(
                        ErrorCode::ValidateGeometry,
                        format!("ellipse {name} {value} must be greater than 0"),
                    ));
                }
            }
        }
        Geometry::Path(path) => validate_path_commands(&path.commands, push),
    }
}

fn validate_path_commands(commands: &[PathCommand], push: &mut impl FnMut(Diagnostic)) {
    if commands.is_empty() {
        push(
            Diagnostic::new(ErrorCode::ValidatePath, "path has no commands")
                .with_hint("start the path with 'move x y'"),
        );
        return;
    }
    let mut open = false;
    for (index, command) in commands.iter().enumerate() {
        match command {
            PathCommand::Move { x, y } => {
                check_path_finite(push, index, "x", *x);
                check_path_finite(push, index, "y", *y);
                open = true;
            }
            PathCommand::Line { x, y } => {
                if !open {
                    push(Diagnostic::new(
                        ErrorCode::ValidatePath,
                        format!("path command {index} 'line' appears before any 'move'"),
                    ));
                }
                check_path_finite(push, index, "x", *x);
                check_path_finite(push, index, "y", *y);
            }
            PathCommand::Quad { cx, cy, x, y } => {
                if !open {
                    push(Diagnostic::new(
                        ErrorCode::ValidatePath,
                        format!("path command {index} 'quad' appears before any 'move'"),
                    ));
                }
                check_path_finite(push, index, "cx", *cx);
                check_path_finite(push, index, "cy", *cy);
                check_path_finite(push, index, "x", *x);
                check_path_finite(push, index, "y", *y);
            }
            PathCommand::Cubic {
                c1x,
                c1y,
                c2x,
                c2y,
                x,
                y,
            } => {
                if !open {
                    push(Diagnostic::new(
                        ErrorCode::ValidatePath,
                        format!("path command {index} 'cubic' appears before any 'move'"),
                    ));
                }
                check_path_finite(push, index, "c1x", *c1x);
                check_path_finite(push, index, "c1y", *c1y);
                check_path_finite(push, index, "c2x", *c2x);
                check_path_finite(push, index, "c2y", *c2y);
                check_path_finite(push, index, "x", *x);
                check_path_finite(push, index, "y", *y);
            }
            PathCommand::Close => {
                if !open {
                    push(Diagnostic::new(
                        ErrorCode::ValidatePath,
                        format!("path command {index} 'close' has no open subpath"),
                    ));
                }
                open = false;
            }
        }
    }
}

fn check_path_finite(push: &mut impl FnMut(Diagnostic), index: usize, name: &str, value: f32) {
    if !value.is_finite() {
        push(Diagnostic::new(
            ErrorCode::ValidateNumber,
            format!("path command {index} {name} must be finite"),
        ));
    }
}

/// Validate a keyframe sequence for one HIR channel.
pub(crate) fn validate_keyframes(
    channel: Channel,
    keyframes: &[Keyframe],
    duration_frames: u32,
    push: &mut impl FnMut(Diagnostic),
) {
    let mut previous = None;
    for (index, keyframe) in keyframes.iter().enumerate() {
        if keyframe.frame >= duration_frames {
            push(
                Diagnostic::new(
                    ErrorCode::ValidateAnimation,
                    format!(
                        "keyframe {index} frame {} is outside duration_frames {}",
                        keyframe.frame, duration_frames
                    ),
                )
                .with_hint("use a frame index from 0 to duration_frames - 1"),
            );
        }
        if let Some(previous) = previous {
            if keyframe.frame <= previous {
                push(
                    Diagnostic::new(
                        ErrorCode::ValidateAnimation,
                        format!(
                            "keyframe {index} frame {} must be greater than the previous frame {previous}",
                            keyframe.frame
                        ),
                    )
                    .with_hint("sort keyframes by frame and use one keyframe per frame"),
                );
            }
        }
        previous = Some(keyframe.frame);
        let color_channel = channel.is_color();
        match (&keyframe.value, color_channel) {
            (KeyframeValue::Color(_), false) => push(Diagnostic::new(
                ErrorCode::ValidateAnimation,
                format!(
                    "channel '{}' needs numeric keyframe values, got a colour",
                    channel.as_str()
                ),
            )),
            (KeyframeValue::Scalar(_), true) => push(Diagnostic::new(
                ErrorCode::ValidateAnimation,
                format!(
                    "channel '{}' needs colour keyframe values such as #ff4d8d",
                    channel.as_str()
                ),
            )),
            (KeyframeValue::Scalar(value), false) => {
                if !value.is_finite() {
                    push(Diagnostic::new(
                        ErrorCode::ValidateNumber,
                        format!(
                            "channel '{}' keyframe value must be finite",
                            channel.as_str()
                        ),
                    ));
                } else if channel == Channel::Opacity && !(0.0..=1.0).contains(value) {
                    push(Diagnostic::new(
                        ErrorCode::ValidateAnimation,
                        format!("opacity keyframe value {value} must be between 0 and 1"),
                    ));
                } else if channel == Channel::StrokeWidth && *value < 0.0 {
                    push(Diagnostic::new(
                        ErrorCode::ValidateAnimation,
                        format!("stroke_width keyframe value {value} must not be negative"),
                    ));
                }
            }
            (KeyframeValue::Color(_), true) => {}
        }
    }
}

fn validate_lir_keyframe_value(
    target: TrackTarget,
    value: &KeyframeValue,
    track_index: usize,
    frame: u32,
    push: &mut impl FnMut(Diagnostic),
) {
    let fail = |message: String, push: &mut dyn FnMut(Diagnostic)| {
        push(Diagnostic::new(
            ErrorCode::ValidateAnimation,
            format!("track {track_index} frame {frame}: {message}"),
        ));
    };
    match target {
        TrackTarget::LayerOpacity(_) => match value {
            KeyframeValue::Scalar(scalar) if scalar.is_finite() => {
                if !(0.0..=1.0).contains(scalar) {
                    fail("opacity value must be between 0 and 1".to_owned(), push);
                }
            }
            KeyframeValue::Scalar(_) => fail("opacity value must be finite".to_owned(), push),
            KeyframeValue::Color(_) => fail("opacity needs a numeric value".to_owned(), push),
        },
        TrackTarget::TransformTranslateX(_)
        | TrackTarget::TransformTranslateY(_)
        | TrackTarget::TransformScaleX(_)
        | TrackTarget::TransformScaleY(_)
        | TrackTarget::TransformRotate(_) => match value {
            KeyframeValue::Scalar(scalar) if scalar.is_finite() => {}
            KeyframeValue::Scalar(_) => fail("transform value must be finite".to_owned(), push),
            KeyframeValue::Color(_) => fail("transform needs a numeric value".to_owned(), push),
        },
        TrackTarget::FillColor(_) | TrackTarget::StrokeColor(_) => match value {
            KeyframeValue::Color(_) => {}
            KeyframeValue::Scalar(_) => fail("colour target needs a colour value".to_owned(), push),
        },
        TrackTarget::StrokeWidth(_) => match value {
            KeyframeValue::Scalar(scalar) if scalar.is_finite() && *scalar >= 0.0 => {}
            KeyframeValue::Scalar(_) => fail(
                "stroke width must be a finite value greater than or equal to 0".to_owned(),
                push,
            ),
            KeyframeValue::Color(_) => fail("stroke width needs a numeric value".to_owned(), push),
        },
    }
}

/// Whether an id follows the v1 identifier grammar.
pub(crate) fn is_valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_ID_LEN
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
}
