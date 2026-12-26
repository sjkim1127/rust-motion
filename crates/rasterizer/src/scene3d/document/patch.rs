//! Patch transactions: small, ID-addressed edits applied atomically to a document.

use super::error::{DocumentError, PatchError};
use super::resolve::{resolve, ResolvedScene};
use super::schema::{FrameSpec, FrameView, NodeSpec, PlaceSide, Placement, Scene3DDocument};
use crate::mesh3d::Mesh3D;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::sync::Arc;

/// Longest accepted `set` path, in segments. The deepest field of a node takes two.
const MAX_PATH_SEGMENTS: usize = 8;

/// One edit. Operations run in order on a copy of the document; the copy replaces the document
/// only when every operation succeeds and the result resolves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PatchOp {
    /// Add a node. Its id must be new.
    Add { node: NodeSpec },
    /// Remove a node, and drop it from the camera's framing targets. Nodes placed against it
    /// must be re-placed or removed in the same patch.
    Remove { id: String },
    /// Replace one field of a node, addressed by a dotted path such as `material.color`,
    /// `shape.radius` or `position`, of at most 8 segments. A `null` value clears an optional
    /// field.
    Set {
        id: String,
        path: String,
        value: Value,
    },
    /// Rest node `id` on top of node `on`. Clears an explicit position.
    Place {
        id: String,
        on: String,
        #[serde(default)]
        offset: Option<[f32; 2]>,
    },
    /// Stand node `id` beside node `target`. Clears an explicit position.
    NextTo {
        id: String,
        target: String,
        side: PlaceSide,
        #[serde(default)]
        gap: Option<f32>,
    },
    /// Frame nodes with the camera (all nodes when `targets` is empty).
    FrameCamera {
        #[serde(default)]
        targets: Vec<String>,
        #[serde(default = "default_margin")]
        margin: f32,
        #[serde(default)]
        view: FrameView,
    },
    /// Place the camera explicitly, replacing any framing.
    SetCamera {
        position: [f32; 3],
        target: [f32; 3],
        #[serde(default)]
        fov_y_deg: Option<f32>,
    },
}

const fn default_margin() -> f32 {
    0.1
}

/// Apply `ops` to a copy of `document` and resolve it. On success, returns the new document and
/// its resolution; on failure, `document` is untouched and the error names the failing operation.
pub fn apply_patch(
    document: &Scene3DDocument,
    ops: &[PatchOp],
    load_asset: &mut dyn FnMut(&str) -> Result<Arc<Mesh3D>, String>,
) -> Result<(Scene3DDocument, ResolvedScene), PatchError> {
    let mut draft = document.clone();
    for (index, op) in ops.iter().enumerate() {
        apply_one(&mut draft, op).map_err(|error| PatchError {
            op_index: Some(index),
            error,
        })?;
    }
    let resolved = resolve(&draft, load_asset).map_err(|error| PatchError {
        op_index: None,
        error,
    })?;
    Ok((draft, resolved))
}

fn node_mut<'a>(
    document: &'a mut Scene3DDocument,
    id: &str,
    referrer: &str,
) -> Result<&'a mut NodeSpec, DocumentError> {
    document
        .node_mut(id)
        .ok_or_else(|| DocumentError::MissingId {
            referrer: referrer.to_string(),
            missing: id.to_string(),
        })
}

/// Fail unless a node with this id exists.
fn require(document: &Scene3DDocument, id: &str, referrer: &str) -> Result<(), DocumentError> {
    match document.node(id) {
        Some(_) => Ok(()),
        None => Err(DocumentError::MissingId {
            referrer: referrer.to_string(),
            missing: id.to_string(),
        }),
    }
}

fn apply_one(document: &mut Scene3DDocument, op: &PatchOp) -> Result<(), DocumentError> {
    match op {
        PatchOp::Add { node } => {
            if document.node(&node.id).is_some() {
                return Err(DocumentError::InvalidId {
                    id: node.id.clone(),
                    reason: "another node already uses this id".to_string(),
                });
            }
            document.nodes.push(node.clone());
        }
        PatchOp::Remove { id } => {
            let before = document.nodes.len();
            document.nodes.retain(|node| &node.id != id);
            if document.nodes.len() == before {
                return Err(DocumentError::MissingId {
                    referrer: "remove".to_string(),
                    missing: id.clone(),
                });
            }
            if let Some(frame) = &mut document.camera.frame {
                frame.targets.retain(|target| target != id);
            }
        }
        PatchOp::Set { id, path, value } => {
            let node = node_mut(document, id, "set")?;
            *node = set_path(node, path, value.clone())?;
        }
        PatchOp::Place { id, on, offset } => {
            require(document, on, "place.on")?;
            let node = node_mut(document, id, "place")?;
            node.position = None;
            node.place = Some(Placement {
                on: Some(on.clone()),
                offset: *offset,
                ..Placement::default()
            });
        }
        PatchOp::NextTo {
            id,
            target,
            side,
            gap,
        } => {
            require(document, target, "next_to.target")?;
            let node = node_mut(document, id, "next_to")?;
            node.position = None;
            node.place = Some(Placement {
                next_to: Some(target.clone()),
                side: Some(*side),
                gap: *gap,
                ..Placement::default()
            });
        }
        PatchOp::FrameCamera {
            targets,
            margin,
            view,
        } => {
            for target in targets {
                require(document, target, "frame_camera.targets")?;
            }
            let camera = &mut document.camera;
            camera.position = None;
            camera.target = None;
            camera.frame = Some(FrameSpec {
                targets: targets.clone(),
                margin: *margin,
                view: *view,
            });
        }
        PatchOp::SetCamera {
            position,
            target,
            fov_y_deg,
        } => {
            let camera = &mut document.camera;
            camera.frame = None;
            camera.position = Some(*position);
            camera.target = Some(*target);
            if let Some(fov) = fov_y_deg {
                camera.fov_y_deg = *fov;
            }
        }
    }
    Ok(())
}

/// A copy of `node` with the field at the dotted `path` replaced by `value`.
fn set_path(node: &NodeSpec, path: &str, value: Value) -> Result<NodeSpec, DocumentError> {
    // Each segment nests the value one level deeper, and a value nested some thousands of levels
    // overflows the stack, which ends the process. The path is not echoed: it may be huge.
    if path.split('.').nth(MAX_PATH_SEGMENTS).is_some() {
        return Err(DocumentError::invalid(
            format!("nodes.{}", node.id),
            format!("a field path has at most {MAX_PATH_SEGMENTS} segments"),
        ));
    }
    let field = format!("nodes.{}.{path}", node.id);
    let segments: Vec<&str> = path.split('.').collect();
    if segments.iter().any(|segment| segment.is_empty()) {
        return Err(DocumentError::invalid(
            field,
            "expected a dotted field path such as 'material.color'",
        ));
    }
    if segments[0] == "id" {
        return Err(DocumentError::invalid(
            field,
            "ids cannot be changed; remove the node and add it under the new id",
        ));
    }
    let mut root = serde_json::to_value(node).map_err(|e| DocumentError::Parse(e.to_string()))?;
    let (last, parents) = segments
        .split_last()
        .ok_or_else(|| DocumentError::invalid(field.clone(), "the path is empty"))?;
    let mut cursor = &mut root;
    for segment in parents {
        let Value::Object(map) = cursor else {
            return Err(DocumentError::invalid(
                field,
                format!("'{segment}' is inside a field that is not an object"),
            ));
        };
        let child = map
            .entry((*segment).to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if child.is_null() {
            *child = Value::Object(Map::new());
        }
        cursor = child;
    }
    let Value::Object(map) = cursor else {
        return Err(DocumentError::invalid(
            field,
            format!("'{last}' is inside a field that is not an object"),
        ));
    };
    if value.is_null() {
        map.remove(*last);
    } else {
        map.insert((*last).to_string(), value);
    }
    serde_json::from_value(root).map_err(|e| DocumentError::invalid(field, e.to_string()))
}
