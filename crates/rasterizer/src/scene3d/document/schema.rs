//! The JSON schema of a scene document. Unknown fields are rejected so that typos surface as
//! errors instead of being ignored.

use super::error::DocumentError;
use serde::{Deserialize, Serialize};

/// The document version this build reads and writes.
pub const DOCUMENT_VERSION: u32 = 1;

/// A declarative 3D scene: nodes addressed by `id`, relations between them, one camera and lights.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene3DDocument {
    /// Schema version; must be [`DOCUMENT_VERSION`].
    #[serde(default = "default_version")]
    pub version: u32,
    /// Output size in pixels. Camera framing and screen-space facts use its aspect ratio.
    #[serde(default)]
    pub viewport: Viewport,
    /// CSS color of the background; transparent when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    /// The single active camera. When absent, the camera frames every node.
    #[serde(default)]
    pub camera: CameraSpec,
    /// Light rig. When absent, a default ambient plus directional light is used; an empty list
    /// means no lights, which renders flat base colors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lights: Option<Vec<LightSpec>>,
    /// Scene nodes, in a flat list.
    #[serde(default)]
    pub nodes: Vec<NodeSpec>,
}

impl Scene3DDocument {
    /// Parse a document from JSON text.
    pub fn from_json(text: &str) -> Result<Self, DocumentError> {
        serde_json::from_str(text).map_err(|error| DocumentError::Parse(error.to_string()))
    }

    /// Parse a document from a JSON value.
    pub fn from_value(value: serde_json::Value) -> Result<Self, DocumentError> {
        serde_json::from_value(value).map_err(|error| DocumentError::Parse(error.to_string()))
    }

    /// The node with this `id`.
    pub fn node(&self, id: &str) -> Option<&NodeSpec> {
        self.nodes.iter().find(|node| node.id == id)
    }

    pub(crate) fn node_mut(&mut self, id: &str) -> Option<&mut NodeSpec> {
        self.nodes.iter_mut().find(|node| node.id == id)
    }
}

const fn default_version() -> u32 {
    DOCUMENT_VERSION
}

/// Output size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
        }
    }
}

/// The camera: either framed automatically (`frame`) or placed explicitly (`position` and
/// `target`). With neither, it frames every node with the default [`FrameSpec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraSpec {
    /// Vertical field of view in degrees.
    #[serde(default = "default_fov")]
    pub fov_y_deg: f32,
    /// Near clipping distance in meters.
    #[serde(default = "default_near")]
    pub near: f32,
    /// Far clipping distance in meters. Framing raises it when the framed nodes extend past it.
    #[serde(default = "default_far")]
    pub far: f32,
    /// Explicit eye position in meters; requires `target` and excludes `frame`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 3]>,
    /// Explicit look-at point in meters; requires `position`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<[f32; 3]>,
    /// Choose position and target so that these nodes fill the frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<FrameSpec>,
}

impl Default for CameraSpec {
    fn default() -> Self {
        Self {
            fov_y_deg: default_fov(),
            near: default_near(),
            far: default_far(),
            position: None,
            target: None,
            frame: None,
        }
    }
}

const fn default_fov() -> f32 {
    45.0
}

const fn default_near() -> f32 {
    0.01
}

const fn default_far() -> f32 {
    1000.0
}

/// Frame a set of nodes: the camera looks at the center of their combined bounds from `view`,
/// at the smallest distance that keeps every bound corner inside the frame minus `margin`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameSpec {
    /// Node ids to frame; all nodes when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    /// Empty border on each side, as a fraction of the frame width and height (`0 <= m < 0.5`).
    #[serde(default = "default_margin")]
    pub margin: f32,
    /// Viewing direction.
    #[serde(default)]
    pub view: FrameView,
}

impl Default for FrameSpec {
    fn default() -> Self {
        Self {
            targets: Vec::new(),
            margin: default_margin(),
            view: FrameView::default(),
        }
    }
}

const fn default_margin() -> f32 {
    0.1
}

/// Where the framing camera looks from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameView {
    /// From +Z, looking toward -Z.
    Front,
    /// From -Z, looking toward +Z.
    Back,
    /// From -X, looking toward +X.
    Left,
    /// From +X, looking toward -X.
    Right,
    /// From above, with +Z toward the bottom of the frame.
    Top,
    /// From front-right and above.
    #[default]
    ThreeQuarter,
}

/// A light source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum LightSpec {
    Ambient {
        #[serde(default = "default_light_color")]
        color: String,
        #[serde(default = "default_ambient_intensity")]
        intensity: f32,
    },
    Directional {
        /// Direction the light travels, e.g. `[0, -1, 0]` for straight down.
        direction: [f32; 3],
        #[serde(default = "default_light_color")]
        color: String,
        #[serde(default = "default_intensity")]
        intensity: f32,
    },
    Point {
        position: [f32; 3],
        #[serde(default = "default_light_color")]
        color: String,
        #[serde(default = "default_intensity")]
        intensity: f32,
        /// Reach in meters.
        #[serde(default = "default_range")]
        range: f32,
    },
}

fn default_light_color() -> String {
    "#ffffff".to_string()
}

const fn default_ambient_intensity() -> f32 {
    0.35
}

const fn default_intensity() -> f32 {
    1.0
}

const fn default_range() -> f32 {
    10.0
}

/// One object in the scene.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeSpec {
    /// Unique, non-empty identifier that relations and patches refer to.
    pub id: String,
    pub shape: ShapeSpec,
    #[serde(default)]
    pub material: MaterialSpec,
    /// Explicit translation in meters. Excludes `place`; the origin when both are absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 3]>,
    /// Rotation in degrees about X, then Y, then Z.
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub rotation_deg: [f32; 3],
    /// Scale factor applied on top of the shape's own dimensions.
    #[serde(default, skip_serializing_if = "Scale::is_one")]
    pub scale: Scale,
    /// Position relative to another node, resolved from its bounds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Placement>,
}

fn is_zero3(value: &[f32; 3]) -> bool {
    *value == [0.0; 3]
}

/// A uniform factor or one factor per axis.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Scale {
    Uniform(f32),
    PerAxis([f32; 3]),
}

impl Default for Scale {
    fn default() -> Self {
        Self::Uniform(1.0)
    }
}

impl Scale {
    pub fn is_one(&self) -> bool {
        self.axes() == [1.0; 3]
    }

    pub fn axes(&self) -> [f32; 3] {
        match *self {
            Self::Uniform(factor) => [factor; 3],
            Self::PerAxis(axes) => axes,
        }
    }
}

/// Built-in primitives (dimensions in meters, centered on the origin) or a glTF asset file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShapeSpec {
    /// Axis-aligned box of width (X), height (Y) and depth (Z).
    Box {
        size: [f32; 3],
    },
    Sphere {
        radius: f32,
    },
    /// Upright cylinder along Y.
    Cylinder {
        radius: f32,
        height: f32,
    },
    /// Ring lying in the XZ plane.
    Torus {
        major_radius: f32,
        minor_radius: f32,
    },
    /// Flat XZ rectangle facing +Y.
    Plane {
        width: f32,
        depth: f32,
    },
    /// A `.glb` or `.gltf` file in its own units (glTF uses meters).
    Gltf {
        path: String,
    },
}

/// Surface appearance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialSpec {
    /// CSS color, e.g. `"#c0392b"` or `"white"`.
    #[serde(default = "default_material_color")]
    pub color: String,
    #[serde(default)]
    pub metallic: f32,
    #[serde(default = "default_roughness")]
    pub roughness: f32,
}

impl Default for MaterialSpec {
    fn default() -> Self {
        Self {
            color: default_material_color(),
            metallic: 0.0,
            roughness: default_roughness(),
        }
    }
}

fn default_material_color() -> String {
    "#cccccc".to_string()
}

const fn default_roughness() -> f32 {
    0.5
}

/// A position relative to another node. Set exactly one of `on` and `next_to`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    /// Rest on the top of this node's bounds, centered on it unless `offset` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// Horizontal `[x, z]` shift from the center of the supporting node, in meters (`on` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<[f32; 2]>,
    /// Stand beside this node, on the same floor level, centered along the other horizontal axis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_to: Option<String>,
    /// Which side of `next_to` to stand on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<PlaceSide>,
    /// Clear distance between the two bounds, in meters (`next_to` only; default 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<f32>,
}

/// A horizontal side of a node's bounds, in world axes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaceSide {
    /// -X
    Left,
    /// +X
    Right,
    /// +Z, toward the default front camera.
    Front,
    /// -Z
    Back,
}
