//! 3D scene documents: `rust-motion scene3d`, and the drawing the studio shares with it.

use crate::args::{Scene3dCommands, EXIT_GENERAL_ERROR, EXIT_VALIDATION_ERROR};
use rust_motion_rasterizer::mesh3d::Mesh3D;
use rust_motion_rasterizer::scene3d::document::{
    render_png, resolve, DocumentError, ModelCache, Picture, Scene3DDocument,
};
use rust_motion_rasterizer::security::{MediaRoot, MediaRootError};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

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

/// Draw the scene document `text`. glTF files are read from inside `folder`. `max_side` shrinks
/// the picture so that its longer side is at most that many pixels.
///
/// # Errors
///
/// A document that cannot be read gives `[<code>] <message>`, the same text the MCP tools return.
pub fn draw_scene(text: &str, folder: &Path, max_side: Option<u32>) -> Result<Picture, String> {
    let coded = |error: DocumentError| format!("[{}] {error}", error.code());
    let document = Scene3DDocument::from_json(text).map_err(coded)?;
    let mut models = ModelCache::default();
    let resolved = resolve(&document, &mut |path: &str| {
        load_asset(folder, path, &mut models)
    })
    .map_err(coded)?;
    render_png(&resolved, max_side)
}

fn load_asset(folder: &Path, path: &str, models: &mut ModelCache) -> Result<Arc<Mesh3D>, String> {
    let file = model_file(folder, path)?;
    models.read(&file)
}

/// Where the model named `path` by a scene in `folder` is: a relative path starting there, or an
/// absolute one that starts with the folder.
///
/// # Errors
///
/// The path leaves the folder, by its text or through a link, or nothing is there.
pub(crate) fn model_file(folder: &Path, path: &str) -> Result<PathBuf, String> {
    let root = MediaRoot::new(folder)
        .map_err(|error| format!("cannot read the scene's folder: {error}"))?;
    root.resolve(path).map_err(|error| match error {
        MediaRootError::Outside => "the file is outside the scene's folder".to_string(),
        MediaRootError::Io(error) => error.to_string(),
    })
}
