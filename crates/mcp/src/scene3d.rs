//! Declarative 3D scene documents (#249): create, patch and inspect one scene per session.
//!
//! The agent states nodes and relations; the engine resolves transforms and returns facts. glTF
//! files are read through the session's media sandbox.

use crate::session::McpSession;
use rust_motion_rasterizer::mesh3d::Mesh3D;
use rust_motion_rasterizer::scene3d::document::{
    apply_patch, inspect, render_png, resolve, DocumentError, InspectReport, ModelCache,
    PatchError, PatchOp, Picture, ResolvedScene, Scene3DDocument,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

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
    fn load_scene_asset(&self, path: &str, models: &mut ModelCache) -> Result<Arc<Mesh3D>, String> {
        let file = self.resolve_media(path)?;
        models.read(&file)
    }

    /// Replace the session's scene with `document`, if it resolves.
    pub fn scene3d_create(&mut self, document: Value) -> Result<InspectReport, String> {
        let document = Scene3DDocument::from_value(document).map_err(|e| document_error(&e))?;
        let mut models = ModelCache::default();
        let resolved = resolve(&document, &mut |path: &str| {
            self.load_scene_asset(path, &mut models)
        })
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
        let mut models = ModelCache::default();
        let (document, resolved) = apply_patch(&state.document, &ops, &mut |path: &str| {
            self.load_scene_asset(path, &mut models)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A self-contained glTF of one triangle.
    const TRIANGLE: &str = r#"{"asset":{"version":"2.0"},
        "buffers":[{"byteLength":36,"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA"}],
        "bufferViews":[{"buffer":0,"byteLength":36}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]}"#;

    fn assert_one_mesh(session: &McpSession, count: usize) {
        let nodes = &session.scene3d.as_ref().expect("a scene").resolved.nodes;
        assert_eq!(nodes.len(), count);
        for node in nodes {
            assert!(Arc::ptr_eq(&node.mesh, &nodes[0].mesh), "{}", node.id);
        }
    }

    #[test]
    fn a_model_is_read_once_however_its_path_is_written() {
        let root = tempfile::tempdir().expect("root");
        std::fs::write(root.path().join("m.gltf"), TRIANGLE).expect("write");
        let mut session = McpSession::with_media_root(root.path());
        let node =
            |id: &str, path: &str| json!({ "id": id, "shape": { "type": "gltf", "path": path } });
        let absolute = root.path().join("m.gltf");
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut nodes = vec![
            node("a", "m.gltf"),
            node("b", "./m.gltf"),
            node("c", "none/../m.gltf"),
            node("d", absolute.to_str().expect("utf-8")),
        ];
        // A second name of the same file.
        #[cfg(unix)]
        {
            std::fs::hard_link(&absolute, root.path().join("h.gltf")).expect("link");
            nodes.push(node("e", "h.gltf"));
        }
        let count = nodes.len();

        session
            .scene3d_create(json!({ "nodes": nodes }))
            .expect("create");
        assert_one_mesh(&session, count);

        session
            .scene3d_apply(json!([{ "op": "add", "node": node("f", "././m.gltf") }]))
            .expect("apply");
        assert_one_mesh(&session, count + 1);
    }
}
