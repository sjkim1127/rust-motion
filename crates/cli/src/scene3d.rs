//! 3D scene documents: `rust-motion scene3d`, and the drawing the studio shares with it.

use crate::args::{Scene3dCommands, EXIT_GENERAL_ERROR, EXIT_VALIDATION_ERROR};
use rust_motion_rasterizer::mesh3d::Mesh3D;
use rust_motion_rasterizer::scene3d::document::{
    gltf_mesh_from_bytes, render_png, resolve, DocumentError, Picture, Scene3DDocument,
};
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Largest glTF file a scene may reference.
pub const MAX_ASSET_BYTES: u64 = 256 * 1024 * 1024;

/// What a `scene3d` command prints.
pub struct Scene3dOutput {
    /// Text for people.
    pub human: String,
    /// The same facts for `--json`.
    pub json: Value,
}

/// A failed `scene3d` command: what to say and how to exit.
#[derive(Debug)]
pub struct Scene3dFailure {
    /// What went wrong. A scene document's errors start with `[<code>]`.
    pub message: String,
    /// The process exit code of the CLI contract.
    pub exit_code: i32,
}

/// Run a `scene3d` command.
///
/// # Errors
///
/// A scene that does not resolve or cannot be drawn exits with [`EXIT_VALIDATION_ERROR`]; a file
/// that cannot be read or written, with [`EXIT_GENERAL_ERROR`]. A failed render leaves an existing
/// output file untouched.
pub fn run(command: &Scene3dCommands) -> Result<Scene3dOutput, Scene3dFailure> {
    let failed = |exit_code, message| Scene3dFailure { message, exit_code };
    match command {
        Scene3dCommands::Render { scene, output } => {
            let text = std::fs::read_to_string(scene).map_err(|error| {
                let message = format!("cannot read {}: {error}", scene.display());
                failed(EXIT_GENERAL_ERROR, message)
            })?;
            let picture = draw_scene(&text, scene_folder(scene), None)
                .map_err(|message| failed(EXIT_VALIDATION_ERROR, message))?;
            std::fs::write(output, &picture.png).map_err(|error| {
                let message = format!("cannot write {}: {error}", output.display());
                failed(EXIT_GENERAL_ERROR, message)
            })?;
            Ok(Scene3dOutput {
                human: format!(
                    "Wrote {} ({}x{})",
                    output.display(),
                    picture.width,
                    picture.height
                ),
                json: json!({
                    "ok": true,
                    "output": output,
                    "width": picture.width,
                    "height": picture.height,
                }),
            })
        }
    }
}

/// The folder that the glTF paths of the scene file `scene` start in, and may not leave.
pub fn scene_folder(scene: &Path) -> &Path {
    scene
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

const OUTSIDE_FOLDER: &str = "the file is outside the scene's folder";

/// Where the model named `path` by a scene in `folder` is.
///
/// Only the text of the path is looked at, so one that leaves the folder is refused before anything
/// on a disk or a network share is touched.
///
/// # Errors
///
/// The path is not relative, or it climbs out of the folder.
pub fn model_path(folder: &Path, path: &str) -> Result<PathBuf, String> {
    let mut depth = 0_usize;
    for component in Path::new(path).components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                depth = depth.checked_sub(1).ok_or(OUTSIDE_FOLDER)?;
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err("a model path must be relative to the scene's folder".to_string());
            }
        }
    }
    Ok(folder.join(path))
}

/// Draw the scene document `text`. glTF files are read from inside `folder`. `max_side` shrinks
/// the picture so that its longer side is at most that many pixels.
///
/// # Errors
///
/// A document that cannot be read gives `[<code>] <message>`, the same text the MCP tools return.
pub fn draw_scene(text: &str, folder: &Path, max_side: Option<u32>) -> Result<Picture, String> {
    let coded = |error: DocumentError| format!("[{}] {error}", error.code());
    let document = Scene3DDocument::from_json(text).map_err(coded)?;
    let resolved = resolve(&document, &mut |path: &str| load_asset(folder, path)).map_err(coded)?;
    render_png(&resolved, max_side)
}

fn load_asset(folder: &Path, path: &str) -> Result<Arc<Mesh3D>, String> {
    model_path(folder, path)?;
    let root = folder
        .canonicalize()
        .map_err(|error| format!("cannot read the scene's folder: {error}"))?;
    // Canonical before the check, so that no symlink leads out of the folder either.
    let file = model_path(&root, path)?
        .canonicalize()
        .map_err(|error| error.to_string())?;
    if !file.starts_with(&root) {
        return Err(OUTSIDE_FOLDER.to_string());
    }
    let size = std::fs::metadata(&file)
        .map_err(|error| error.to_string())?
        .len();
    if size > MAX_ASSET_BYTES {
        return Err(format!(
            "the file is {size} bytes; the limit is {MAX_ASSET_BYTES}"
        ));
    }
    let bytes = std::fs::read(&file).map_err(|error| error.to_string())?;
    gltf_mesh_from_bytes(&bytes).map(Arc::new)
}
