//! High-level IR (HIR): the typed, declarative scene and timeline model.
//!
//! The HIR is the contract shared by the VEX text DSL, JSON input, the validator and the
//! compiler. It deliberately has no XML, CSS or DOM types: every attribute has a concrete type
//! and names its unit (pixels, degrees, composition frames).

use crate::error::{Diagnostic, ErrorCode};
use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

/// The only HIR schema version understood by this crate.
pub const HIR_VERSION: u32 = 1;

/// One 8-bit-per-channel sRGB colour with straight alpha.
///
/// JSON and the DSL represent colours as `#rrggbb` (opaque) or `#rrggbbaa`; the serializer always
/// writes the canonical lowercase form and omits `aa` when alpha is 255.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Default for Color {
    fn default() -> Self {
        Self::TRANSPARENT
    }
}

impl Color {
    pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);
    pub const BLACK: Self = Self::rgba(0, 0, 0, 255);
    pub const WHITE: Self = Self::rgba(255, 255, 255, 255);

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::rgba(r, g, b, 255)
    }

    /// Parse exactly six or eight hexadecimal digits without a leading `#`.
    pub fn from_hex(hex: &str) -> Option<Self> {
        if !(hex.len() == 6 || hex.len() == 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |index: usize| u8::from_str_radix(&hex[index..index + 2], 16).ok();
        let r = byte(0)?;
        let g = byte(2)?;
        let b = byte(4)?;
        let a = if hex.len() == 8 { byte(6)? } else { 255 };
        Some(Self::rgba(r, g, b, a))
    }

    /// Parse a `#rrggbb` or `#rrggbbaa` colour string.
    pub fn parse_prefixed(value: &str) -> Option<Self> {
        value.strip_prefix('#').and_then(Self::from_hex)
    }

    /// Canonical lowercase `#rrggbb` (alpha 255) or `#rrggbbaa`.
    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl FromStr for Color {
    type Err = Diagnostic;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse_prefixed(value).ok_or_else(|| {
            Diagnostic::new(
                ErrorCode::ParseInvalidColor,
                format!("invalid colour '{value}'; expected #rrggbb or #rrggbbaa"),
            )
        })
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

struct ColorVisitor;

impl Visitor<'_> for ColorVisitor {
    type Value = Color;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a colour string like #rrggbb or #rrggbbaa")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Color::parse_prefixed(value).ok_or_else(|| {
            E::custom(format!(
                "invalid colour '{value}'; expected #rrggbb or #rrggbbaa"
            ))
        })
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(ColorVisitor)
    }
}

/// A positive rational frame rate such as 30/1 or 30000/1001.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameRate {
    pub num: u32,
    pub den: u32,
}

impl FrameRate {
    pub const fn new(num: u32, den: u32) -> Self {
        Self { num, den }
    }

    pub const fn integer(num: u32) -> Self {
        Self { num, den: 1 }
    }

    /// Reduce the fraction with the greatest common divisor; zero parts become `1`.
    pub const fn normalized(self) -> Self {
        if self.num == 0 || self.den == 0 {
            return self;
        }
        let mut a = self.num;
        let mut b = self.den;
        while b != 0 {
            let r = a % b;
            a = b;
            b = r;
        }
        Self {
            num: self.num / a,
            den: self.den / a,
        }
    }

    pub fn as_f64(self) -> f64 {
        f64::from(self.num) / f64::from(self.den)
    }
}

impl Default for FrameRate {
    fn default() -> Self {
        Self::integer(30)
    }
}

fn default_fps() -> FrameRate {
    FrameRate::default()
}

fn default_version() -> u32 {
    HIR_VERSION
}

fn default_opacity() -> f32 {
    1.0
}

fn default_scale() -> f32 {
    1.0
}

fn default_miter_limit() -> f32 {
    4.0
}

/// Root of a VEX scene and timeline.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    /// HIR schema version. Must be 1.
    #[serde(default = "default_version")]
    pub version: u32,
    pub width: u32,
    pub height: u32,
    #[serde(default = "default_fps")]
    pub fps: FrameRate,
    pub duration_frames: u32,
    #[serde(default)]
    pub background: Color,
    /// Top-level nodes in painter's order: the first node is drawn first (bottom-most).
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub animations: Vec<Animation>,
}

impl Scene {
    /// A static, single-frame scene with a transparent background.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            version: HIR_VERSION,
            width,
            height,
            fps: FrameRate::default(),
            duration_frames: 1,
            background: Color::TRANSPARENT,
            nodes: Vec::new(),
            animations: Vec::new(),
        }
    }
}

/// A group or shape node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Node {
    Group(GroupNode),
    Shape(ShapeNode),
}

impl Node {
    pub fn id(&self) -> &str {
        match self {
            Self::Group(node) => &node.id,
            Self::Shape(node) => &node.id,
        }
    }

    pub fn transform(&self) -> &Transform {
        match self {
            Self::Group(node) => &node.transform,
            Self::Shape(node) => &node.transform,
        }
    }

    pub fn opacity(&self) -> f32 {
        match self {
            Self::Group(node) => node.opacity,
            Self::Shape(node) => node.opacity,
        }
    }
}

/// A container that applies its transform and opacity to its children.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupNode {
    pub id: String,
    #[serde(default)]
    pub transform: Transform,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    /// Children in painter's order (first drawn first).
    #[serde(default)]
    pub children: Vec<Node>,
}

/// A geometry node with optional fill and stroke paints.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShapeNode {
    pub id: String,
    #[serde(default)]
    pub transform: Transform,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    pub geometry: Geometry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Fill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Stroke>,
}

/// Typed 2D transform components.
///
/// The local matrix is `T(origin) * T(translate) * R(rotate) * S(scale) * T(-origin)`, where
/// positive rotation is clockwise in screen coordinates (x right, y down).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transform {
    #[serde(default)]
    pub translate_x: f32,
    #[serde(default)]
    pub translate_y: f32,
    #[serde(default = "default_scale")]
    pub scale_x: f32,
    #[serde(default = "default_scale")]
    pub scale_y: f32,
    /// Clockwise rotation in degrees.
    #[serde(default)]
    pub rotate: f32,
    #[serde(default)]
    pub origin_x: f32,
    #[serde(default)]
    pub origin_y: f32,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            translate_x: 0.0,
            translate_y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotate: 0.0,
            origin_x: 0.0,
            origin_y: 0.0,
        }
    }
}

/// Shape geometry in scene coordinates before transforms.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Geometry {
    Rect(RectGeometry),
    Circle(CircleGeometry),
    Ellipse(EllipseGeometry),
    Path(PathGeometry),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RectGeometry {
    #[serde(default)]
    pub x: f32,
    #[serde(default)]
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Corner radii in clockwise order from the top-left: `[tl, tr, br, bl]`.
    #[serde(default)]
    pub corner_radii: [f32; 4],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CircleGeometry {
    #[serde(default)]
    pub cx: f32,
    #[serde(default)]
    pub cy: f32,
    pub radius: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EllipseGeometry {
    #[serde(default)]
    pub cx: f32,
    #[serde(default)]
    pub cy: f32,
    pub rx: f32,
    pub ry: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathGeometry {
    pub commands: Vec<PathCommand>,
}

/// Absolute path commands supported by VEX v1 (no implicit repeated commands, no arcs).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PathCommand {
    Move {
        x: f32,
        y: f32,
    },
    Line {
        x: f32,
        y: f32,
    },
    Quad {
        cx: f32,
        cy: f32,
        x: f32,
        y: f32,
    },
    Cubic {
        c1x: f32,
        c1y: f32,
        c2x: f32,
        c2y: f32,
        x: f32,
        y: f32,
    },
    Close,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FillRule {
    #[default]
    #[serde(rename = "nonzero")]
    NonZero,
    #[serde(rename = "evenodd")]
    EvenOdd,
}

impl FillRule {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NonZero => "nonzero",
            Self::EvenOdd => "evenodd",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fill {
    pub color: Color,
    #[serde(default)]
    pub rule: FillRule,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineCap {
    #[default]
    Butt,
    Round,
    Square,
}

impl LineCap {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Butt => "butt",
            Self::Round => "round",
            Self::Square => "square",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineJoin {
    #[default]
    Miter,
    Round,
    Bevel,
}

impl LineJoin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Miter => "miter",
            Self::Round => "round",
            Self::Bevel => "bevel",
        }
    }
}

/// Stroke paint and stroke geometry parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stroke {
    pub color: Color,
    pub width: f32,
    #[serde(default)]
    pub cap: LineCap,
    #[serde(default)]
    pub join: LineJoin,
    #[serde(default = "default_miter_limit")]
    pub miter_limit: f32,
    /// Alternating on/off dash lengths. Empty means a solid stroke.
    #[serde(default)]
    pub dash: Vec<f32>,
    #[serde(default)]
    pub dash_offset: f32,
}

impl Stroke {
    pub fn solid(color: Color, width: f32) -> Self {
        Self {
            color,
            width,
            cap: LineCap::default(),
            join: LineJoin::default(),
            miter_limit: default_miter_limit(),
            dash: Vec::new(),
            dash_offset: 0.0,
        }
    }
}

/// Animatable property channels in VEX v1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Opacity,
    TranslateX,
    TranslateY,
    ScaleX,
    ScaleY,
    Rotate,
    FillColor,
    StrokeColor,
    StrokeWidth,
}

impl Channel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Opacity => "opacity",
            Self::TranslateX => "translate_x",
            Self::TranslateY => "translate_y",
            Self::ScaleX => "scale_x",
            Self::ScaleY => "scale_y",
            Self::Rotate => "rotate",
            Self::FillColor => "fill_color",
            Self::StrokeColor => "stroke_color",
            Self::StrokeWidth => "stroke_width",
        }
    }

    pub const fn is_color(self) -> bool {
        matches!(self, Self::FillColor | Self::StrokeColor)
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "opacity" => Some(Self::Opacity),
            "translate_x" => Some(Self::TranslateX),
            "translate_y" => Some(Self::TranslateY),
            "scale_x" => Some(Self::ScaleX),
            "scale_y" => Some(Self::ScaleY),
            "rotate" => Some(Self::Rotate),
            "fill_color" => Some(Self::FillColor),
            "stroke_color" => Some(Self::StrokeColor),
            "stroke_width" => Some(Self::StrokeWidth),
            _ => None,
        }
    }
}

/// Easing curve used from one keyframe to the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Easing {
    #[default]
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    Hold,
}

impl Easing {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::EaseIn => "ease_in",
            Self::EaseOut => "ease_out",
            Self::EaseInOut => "ease_in_out",
            Self::Hold => "hold",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "linear" => Some(Self::Linear),
            "ease_in" => Some(Self::EaseIn),
            "ease_out" => Some(Self::EaseOut),
            "ease_in_out" => Some(Self::EaseInOut),
            "hold" => Some(Self::Hold),
            _ => None,
        }
    }
}

/// A scalar or colour keyframe value. The channel determines which variant is valid.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum KeyframeValue {
    Scalar(f32),
    Color(Color),
}

impl KeyframeValue {
    pub fn as_scalar(&self) -> Option<f32> {
        match self {
            Self::Scalar(value) => Some(*value),
            Self::Color(_) => None,
        }
    }

    pub fn as_color(&self) -> Option<Color> {
        match self {
            Self::Scalar(_) => None,
            Self::Color(color) => Some(*color),
        }
    }
}

/// One keyframe. `easing` applies from this keyframe to the next and is ignored on the last one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keyframe {
    /// Composition frame, zero-based.
    pub frame: u32,
    pub value: KeyframeValue,
    #[serde(default)]
    pub easing: Easing,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub channel: Channel,
    pub keyframes: Vec<Keyframe>,
}

/// Animation tracks targeting one node id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Animation {
    pub target: String,
    pub tracks: Vec<Track>,
}
