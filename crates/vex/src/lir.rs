//! Low-level IR (LIR): flat typed tables, draw commands and resolved timeline tracks.
//!
//! The LIR is what the VEX binary container stores. Groups are represented as explicit
//! `PushLayer` / `PopLayer` command scopes instead of a recursive tree, so a backend can walk one
//! flat command stream per frame without traversing host-language objects.

use crate::hir::{Channel, Color, Fill, FrameRate, Geometry, Keyframe, Stroke, Transform};
use serde::{Deserialize, Serialize};

/// A compiled VEX scene.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lir {
    pub width: u32,
    pub height: u32,
    pub fps: FrameRate,
    pub duration_frames: u32,
    pub background: Color,
    /// Transform table. Nodes reference entries by index.
    pub transforms: Vec<Transform>,
    /// Layer scopes in node preorder. Every node has one layer.
    pub layers: Vec<Layer>,
    /// Geometry table referenced by `Command::Draw`.
    pub geometries: Vec<Geometry>,
    /// Fill table referenced by `Command::Draw` and fill-colour tracks.
    pub fills: Vec<Fill>,
    /// Stroke table referenced by `Command::Draw` and stroke tracks.
    pub strokes: Vec<Stroke>,
    /// Flat command stream executed in order.
    pub commands: Vec<Command>,
    /// Timeline tracks with targets resolved to table indices.
    pub tracks: Vec<LirTrack>,
}

/// One layer scope in the LIR.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    /// Stable node id from the HIR, kept as a UTF-8 debug label.
    pub label: String,
    /// Index into [`Lir::transforms`].
    pub transform: u32,
    /// Base opacity in `0..=1`; a `LayerOpacity` track may override it per frame.
    pub opacity: f32,
}

/// A flat draw/scope command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    /// Push a layer's local transform and opacity onto the evaluation stack.
    PushLayer { layer: u32 },
    /// Draw one geometry with optional fill and stroke table entries.
    Draw {
        geometry: u32,
        fill: Option<u32>,
        stroke: Option<u32>,
    },
    /// Pop the innermost layer scope.
    PopLayer,
}

/// A resolved animation target. Indices refer to tables in [`Lir`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "index", rename_all = "snake_case")]
pub enum TrackTarget {
    LayerOpacity(u32),
    TransformTranslateX(u32),
    TransformTranslateY(u32),
    TransformScaleX(u32),
    TransformScaleY(u32),
    TransformRotate(u32),
    FillColor(u32),
    StrokeColor(u32),
    StrokeWidth(u32),
}

impl TrackTarget {
    /// Canonical snake_case name used in JSON inspection output.
    pub const fn kind_name(self) -> &'static str {
        match self {
            Self::LayerOpacity(_) => "layer_opacity",
            Self::TransformTranslateX(_) => "transform_translate_x",
            Self::TransformTranslateY(_) => "transform_translate_y",
            Self::TransformScaleX(_) => "transform_scale_x",
            Self::TransformScaleY(_) => "transform_scale_y",
            Self::TransformRotate(_) => "transform_rotate",
            Self::FillColor(_) => "fill_color",
            Self::StrokeColor(_) => "stroke_color",
            Self::StrokeWidth(_) => "stroke_width",
        }
    }

    pub const fn index(self) -> u32 {
        match self {
            Self::LayerOpacity(index)
            | Self::TransformTranslateX(index)
            | Self::TransformTranslateY(index)
            | Self::TransformScaleX(index)
            | Self::TransformScaleY(index)
            | Self::TransformRotate(index)
            | Self::FillColor(index)
            | Self::StrokeColor(index)
            | Self::StrokeWidth(index) => index,
        }
    }

    pub const fn is_color(self) -> bool {
        matches!(self, Self::FillColor(_) | Self::StrokeColor(_))
    }

    /// Build a target for a HIR channel and resolved table index.
    pub const fn from_channel(channel: Channel, index: u32) -> Self {
        match channel {
            Channel::Opacity => Self::LayerOpacity(index),
            Channel::TranslateX => Self::TransformTranslateX(index),
            Channel::TranslateY => Self::TransformTranslateY(index),
            Channel::ScaleX => Self::TransformScaleX(index),
            Channel::ScaleY => Self::TransformScaleY(index),
            Channel::Rotate => Self::TransformRotate(index),
            Channel::FillColor => Self::FillColor(index),
            Channel::StrokeColor => Self::StrokeColor(index),
            Channel::StrokeWidth => Self::StrokeWidth(index),
        }
    }
}

/// A LIR track with a resolved target.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LirTrack {
    pub target: TrackTarget,
    pub keyframes: Vec<Keyframe>,
}

/// Flat statistics used by `check`, `compile`, `inspect` and `explain`-style reports.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    pub nodes: usize,
    pub groups: usize,
    pub shapes: usize,
    pub layers: usize,
    pub transforms: usize,
    pub geometries: usize,
    pub fills: usize,
    pub strokes: usize,
    pub path_commands: usize,
    pub commands: usize,
    pub tracks: usize,
    pub keyframes: usize,
}

/// Scene metadata without table contents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneSummary {
    pub width: u32,
    pub height: u32,
    pub fps: FrameRate,
    pub duration_frames: u32,
    pub background: Color,
}

impl Lir {
    /// Flat table and timeline counts.
    pub fn stats(&self) -> Stats {
        let shapes = self
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Draw { .. }))
            .count();
        let path_commands = self
            .geometries
            .iter()
            .map(|geometry| match geometry {
                Geometry::Path(path) => path.commands.len(),
                _ => 0,
            })
            .sum();
        Stats {
            nodes: self.layers.len(),
            groups: self.layers.len().saturating_sub(shapes),
            shapes,
            layers: self.layers.len(),
            transforms: self.transforms.len(),
            geometries: self.geometries.len(),
            fills: self.fills.len(),
            strokes: self.strokes.len(),
            path_commands,
            commands: self.commands.len(),
            tracks: self.tracks.len(),
            keyframes: self.tracks.iter().map(|track| track.keyframes.len()).sum(),
        }
    }

    /// Scene metadata summary.
    pub fn summary(&self) -> SceneSummary {
        SceneSummary {
            width: self.width,
            height: self.height,
            fps: self.fps,
            duration_frames: self.duration_frames,
            background: self.background,
        }
    }
}
