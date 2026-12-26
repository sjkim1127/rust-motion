//! Structured facts about a resolved scene, so an agent can check its result without pixels.
//!
//! Numbers are rounded (meters to 0.01 mm, pixels to 0.01 px, fractions to 1e-4) so that reports
//! compare equal across platforms whose math libraries differ in the last bit.

use super::resolve::ResolvedScene;
use super::schema::FrameView;
use crate::mesh3d::Vec3;
use crate::scene3d::Aabb3D;
use serde::{Deserialize, Serialize};

/// Overlap below this many meters on any axis counts as touching, not interpenetrating.
const CONTACT_TOLERANCE: f32 = 1e-4;

/// The most interpenetrating pairs a report lists. The pairs grow with the square of the number of
/// nodes, so a report of all of them can take gigabytes.
const MAX_LISTED_INTERPENETRATIONS: usize = 1000;

const NOTES: [&str; 3] = [
    "bounds are axis-aligned boxes around the transformed mesh vertices",
    "interpenetration compares those boxes, so rotated or concave shapes can report overlap their meshes do not have",
    "screen boxes bound the projected mesh vertices; occlusion between nodes is not computed",
];

/// Facts about a resolved scene.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InspectReport {
    pub viewport: ViewportFacts,
    pub camera: CameraFacts,
    /// One entry per node, in document order.
    pub nodes: Vec<NodeFacts>,
    /// Pairs of nodes whose bounds overlap by more than 0.1 mm on every axis, in document order.
    /// Only the first 1000 are listed; when there are more, `notes` says how many there are.
    pub interpenetrations: Vec<Interpenetration>,
    /// Ids of nodes that are not entirely inside the frame.
    pub out_of_frame: Vec<String>,
    /// How the facts were computed, and what they do not cover.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewportFacts {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraFacts {
    pub position: [f64; 3],
    pub target: [f64; 3],
    pub fov_y_deg: f64,
    pub near: f64,
    pub far: f64,
    /// Present when the camera was framed automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framed: Option<FramedFacts>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FramedFacts {
    pub targets: Vec<String>,
    pub margin: f64,
    pub view: FrameView,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AabbFacts {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

/// Pixel rectangle, origin at the top-left of the frame. May extend past the frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ScreenBox {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

/// How much of a node lies inside the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InFrame {
    Full,
    Partial,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeFacts {
    pub id: String,
    pub world_aabb: AabbFacts,
    /// Width, height and depth of `world_aabb` in meters.
    pub size: [f64; 3],
    pub center: [f64; 3],
    /// Bounds of the projected vertices that lie between the near and far planes.
    pub screen_bbox: Option<ScreenBox>,
    /// Fraction of the frame area covered by `screen_bbox` (clipped to the frame).
    pub frame_coverage: f64,
    pub in_frame: InFrame,
    pub clipped_by_frame_edge: bool,
    pub clipped_by_near_plane: bool,
    pub clipped_by_far_plane: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Interpenetration {
    pub a: String,
    pub b: String,
    /// Overlap of the two bounds along X, Y and Z, in meters.
    pub overlap: [f64; 3],
}

/// Report the facts about a resolved scene.
pub fn inspect(resolved: &ResolvedScene) -> InspectReport {
    let (width, height) = (
        resolved.viewport.width as f32,
        resolved.viewport.height as f32,
    );
    let camera = &resolved.camera.camera;
    let view = camera.view_matrix();

    let mut nodes = Vec::with_capacity(resolved.nodes.len());
    let mut out_of_frame = Vec::new();
    for node in &resolved.nodes {
        let world = node.world_matrix();
        let mut near_clipped = false;
        let mut far_clipped = false;
        let mut bbox: Option<(f32, f32, f32, f32)> = None;
        for &vertex in &node.mesh.vertices {
            let point = world.transform_point(vertex);
            let depth = -view.transform_point(point).z;
            if depth < camera.near_clip {
                near_clipped = true;
                continue;
            }
            if depth > camera.far_clip {
                far_clipped = true;
                continue;
            }
            let Some((x, y, _)) = camera.project_point(point, width, height) else {
                continue;
            };
            bbox = Some(match bbox {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
        }

        let (screen_bbox, coverage, edge_clipped, inside_any) = match bbox {
            None => (None, 0.0, false, false),
            Some((x0, y0, x1, y1)) => {
                let edge = x0 < 0.0 || y0 < 0.0 || x1 > width || y1 > height;
                let overlap_w = (x1.min(width) - x0.max(0.0)).max(0.0);
                let overlap_h = (y1.min(height) - y0.max(0.0)).max(0.0);
                let inside = x1 >= 0.0 && y1 >= 0.0 && x0 <= width && y0 <= height;
                let coverage = (overlap_w * overlap_h) / (width * height);
                let screen = ScreenBox {
                    x0: round(x0, PIXELS),
                    y0: round(y0, PIXELS),
                    x1: round(x1, PIXELS),
                    y1: round(y1, PIXELS),
                };
                (Some(screen), coverage, edge, inside)
            }
        };
        let in_frame = if !inside_any {
            InFrame::None
        } else if edge_clipped || near_clipped || far_clipped {
            InFrame::Partial
        } else {
            InFrame::Full
        };
        if in_frame != InFrame::Full {
            out_of_frame.push(node.id.clone());
        }
        nodes.push(NodeFacts {
            id: node.id.clone(),
            world_aabb: aabb_facts(&node.world_aabb),
            size: vec_facts(node.world_aabb.size()),
            center: vec_facts(node.world_aabb.center()),
            screen_bbox,
            frame_coverage: round(coverage, FRACTION),
            in_frame,
            clipped_by_frame_edge: edge_clipped,
            clipped_by_near_plane: near_clipped,
            clipped_by_far_plane: far_clipped,
        });
    }

    let mut interpenetrations = Vec::new();
    let mut pairs = 0_u64;
    for (i, a) in resolved.nodes.iter().enumerate() {
        for b in &resolved.nodes[i + 1..] {
            if let Some(overlap) = overlap(&a.world_aabb, &b.world_aabb) {
                pairs += 1;
                if interpenetrations.len() < MAX_LISTED_INTERPENETRATIONS {
                    interpenetrations.push(Interpenetration {
                        a: a.id.clone(),
                        b: b.id.clone(),
                        overlap: vec_facts(overlap),
                    });
                }
            }
        }
    }
    let mut notes: Vec<String> = NOTES.iter().map(|note| (*note).to_string()).collect();
    if pairs > interpenetrations.len() as u64 {
        notes.push(format!(
            "interpenetrations lists only the first {} of {pairs} overlapping pairs",
            interpenetrations.len()
        ));
    }

    InspectReport {
        viewport: ViewportFacts {
            width: resolved.viewport.width,
            height: resolved.viewport.height,
        },
        camera: CameraFacts {
            position: vec_facts(camera.position),
            target: vec_facts(camera.target),
            fov_y_deg: round(camera.fov_y_deg, FRACTION),
            near: round(camera.near_clip, METERS),
            far: round(camera.far_clip, METERS),
            framed: resolved.camera.framed.as_ref().map(|frame| FramedFacts {
                targets: frame.targets.clone(),
                margin: round(frame.margin, FRACTION),
                view: frame.view,
            }),
        },
        nodes,
        interpenetrations,
        out_of_frame,
        notes,
    }
}

/// Overlap extents when the boxes overlap by more than the contact tolerance on every axis.
fn overlap(a: &Aabb3D, b: &Aabb3D) -> Option<Vec3> {
    let x = a.max.x.min(b.max.x) - a.min.x.max(b.min.x);
    let y = a.max.y.min(b.max.y) - a.min.y.max(b.min.y);
    let z = a.max.z.min(b.max.z) - a.min.z.max(b.min.z);
    (x > CONTACT_TOLERANCE && y > CONTACT_TOLERANCE && z > CONTACT_TOLERANCE)
        .then(|| Vec3::new(x, y, z))
}

const METERS: f64 = 1e5;
const PIXELS: f64 = 1e2;
const FRACTION: f64 = 1e4;

fn round(value: f32, scale: f64) -> f64 {
    // `+ 0.0` turns -0.0 into 0.0, so that reports never differ only in the sign of zero.
    (f64::from(value) * scale).round() / scale + 0.0
}

fn vec_facts(v: Vec3) -> [f64; 3] {
    [round(v.x, METERS), round(v.y, METERS), round(v.z, METERS)]
}

fn aabb_facts(aabb: &Aabb3D) -> AabbFacts {
    AabbFacts {
        min: vec_facts(aabb.min),
        max: vec_facts(aabb.max),
    }
}
