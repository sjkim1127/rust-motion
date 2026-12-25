//! Declarative 3D scene documents (#249): create, patch and inspect one scene per session.
//!
//! The agent states nodes and relations; the engine resolves transforms and returns facts. glTF
//! files are read through the session's media sandbox.

use crate::session::McpSession;
use rust_motion_rasterizer::mesh3d::Mesh3D;
use rust_motion_rasterizer::scene3d::document::{
    apply_patch, gltf_mesh_from_bytes, inspect, render_png, resolve, DocumentError, InspectReport,
    PatchError, PatchOp, Picture, ResolvedScene, Scene3DDocument,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Largest glTF file a scene may reference.
const MAX_ASSET_BYTES: u64 = 256 * 1024 * 1024;

/// The session's current scene document and its resolution.
pub struct Scene3DState {
    pub document: Scene3DDocument,
    pub resolved: ResolvedScene,
}

fn document_error(error: &DocumentError) -> String {
    format!("[{}] {error}", error.code())
}

fn patch_error(error: &PatchError) -> String {
    format!("[{}] {error}", error.error.code())
}

impl McpSession {
    fn load_scene_asset(&self, path: &str) -> Result<Arc<Mesh3D>, String> {
        let resolved = self.resolve_media(path)?;
        let size = std::fs::metadata(&resolved)
            .map_err(|error| error.to_string())?
            .len();
        if size > MAX_ASSET_BYTES {
            return Err(format!(
                "the file is {size} bytes; the limit is {MAX_ASSET_BYTES}"
            ));
        }
        let bytes = std::fs::read(&resolved).map_err(|error| error.to_string())?;
        gltf_mesh_from_bytes(&bytes).map(Arc::new)
    }

    /// Replace the session's scene with `document`, if it resolves.
    pub fn scene3d_create(&mut self, document: Value) -> Result<InspectReport, String> {
        let document = Scene3DDocument::from_value(document).map_err(|e| document_error(&e))?;
        let resolved = resolve(&document, &mut |path: &str| self.load_scene_asset(path))
            .map_err(|e| document_error(&e))?;
        let report = inspect(&resolved);
        self.scene3d = Some(Scene3DState { document, resolved });
        Ok(report)
    }

    /// Apply patch operations atomically. Returns the new report and which node ids were added,
    /// moved or resized, or removed.
    pub fn scene3d_apply(
        &mut self,
        ops: Value,
    ) -> Result<(InspectReport, Vec<String>, Vec<String>), String> {
        let state = self
            .scene3d
            .as_ref()
            .ok_or("no scene: call scene3d_create first")?;
        let ops: Vec<PatchOp> = serde_json::from_value(ops)
            .map_err(|error| format!("[parse] invalid 'ops': {error}"))?;
        if ops.is_empty() {
            return Err("invalid 'ops': give at least one operation".to_string());
        }
        let (document, resolved) = apply_patch(&state.document, &ops, &mut |path: &str| {
            self.load_scene_asset(path)
        })
        .map_err(|e| patch_error(&e))?;

        let before = &state.resolved;
        let changed = resolved
            .nodes
            .iter()
            .filter(|node| {
                before
                    .node(&node.id)
                    .is_none_or(|old| old.world_aabb != node.world_aabb)
            })
            .map(|node| node.id.clone())
            .collect();
        let remaining: BTreeSet<&str> = resolved.nodes.iter().map(|n| n.id.as_str()).collect();
        let removed = before
            .nodes
            .iter()
            .filter(|node| !remaining.contains(node.id.as_str()))
            .map(|node| node.id.clone())
            .collect();

        let report = inspect(&resolved);
        self.scene3d = Some(Scene3DState { document, resolved });
        Ok((report, changed, removed))
    }

    /// Draw the current scene with the CPU renderer, its longer side at most `max_side` pixels.
    pub fn scene3d_render(&self, max_side: u32) -> Result<Picture, String> {
        if !(64..=4096).contains(&max_side) {
            return Err(format!(
                "invalid 'max_side': {max_side} is not between 64 and 4096"
            ));
        }
        let state = self
            .scene3d
            .as_ref()
            .ok_or("no scene: call scene3d_create first")?;
        render_png(&state.resolved, Some(max_side))
    }

    /// The current scene's report, and optionally its document.
    pub fn scene3d_inspect(&self, include_document: bool) -> Result<Value, String> {
        let state = self
            .scene3d
            .as_ref()
            .ok_or("no scene: call scene3d_create first")?;
        let mut result = json!({ "status": "ok", "report": inspect(&state.resolved) });
        if include_document {
            result["document"] =
                serde_json::to_value(&state.document).map_err(|error| error.to_string())?;
        }
        Ok(result)
    }
}
