//! The studio's scene mode: read a 3D scene file again and again, draw what changed, and tell the
//! open pages.

use super::MAX_REQUEST_BYTES;
use crate::scene3d::{draw_scene, model_file, scene_folder};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{any, get};
use axum::{Json, Router};
use rust_motion_rasterizer::scene3d::document::{Picture, Scene3DDocument, ShapeSpec};
use serde_json::{json, Value};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::sync::watch;
use tracing::{error, info, warn};

/// How often the scene file is read.
pub const POLL_INTERVAL: Duration = Duration::from_millis(200);

/// The longest side of the picture the studio shows.
pub const PREVIEW_MAX_SIDE: u32 = 1920;

/// What the studio shows: the last picture that could be drawn, and what is wrong with the file
/// now, if anything is.
#[derive(Clone, Debug, Default)]
pub struct SceneView {
    /// Grows by one each time the view changes. Zero before the first one.
    pub revision: u64,
    /// The last scene that could be drawn.
    pub picture: Option<Arc<Picture>>,
    /// Why the file as it is now cannot be drawn.
    pub error: Option<String>,
}

/// What one look at the scene found.
#[derive(Clone, PartialEq)]
struct Reading {
    text: Result<String, String>,
    /// The size and time of each model file the scene names, so that a model that arrives or
    /// changes is drawn although the scene file stays the same.
    models: Vec<Option<(u64, SystemTime)>>,
}

/// Follows one scene file.
pub struct SceneWatcher {
    path: PathBuf,
    /// What the current view was made from.
    shown: Option<Reading>,
    /// What the last poll read.
    seen: Option<Reading>,
    view: SceneView,
}

impl SceneWatcher {
    /// Follow `path`, which does not have to exist yet.
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            shown: None,
            seen: None,
            view: SceneView::default(),
        }
    }

    /// Read the file once. Returns the new view when it changed.
    ///
    /// A file caught in the middle of a save looks broken, so a failure is reported only when two
    /// polls in a row read the same thing.
    pub fn poll(&mut self) -> Option<SceneView> {
        let reading = self.read();
        let settled = self.seen.as_ref() == Some(&reading);
        self.seen = Some(reading.clone());
        if self.shown.as_ref() == Some(&reading) {
            return None;
        }
        match reading.text.clone().and_then(|text| self.draw(&text)) {
            Ok(picture) => {
                self.view.picture = Some(Arc::new(picture));
                self.view.error = None;
            }
            Err(_) if !settled => return None,
            Err(error) => self.view.error = Some(error),
        }
        self.shown = Some(reading);
        self.view.revision += 1;
        Some(self.view.clone())
    }

    fn read(&self) -> Reading {
        let unreadable = |reason: String| format!("cannot read {}: {reason}", self.path.display());
        // Reading a FIFO need never end, and the watching would end with it.
        let text = match std::fs::metadata(&self.path) {
            Ok(found) if !found.is_file() => Err(unreadable("it is not a file".to_string())),
            _ => std::fs::read_to_string(&self.path).map_err(|error| unreadable(error.to_string())),
        };
        let document = text.as_deref().ok().map(Scene3DDocument::from_json);
        let models = match document {
            Some(Ok(document)) => document
                .nodes
                .iter()
                .filter_map(|node| match &node.shape {
                    ShapeSpec::Gltf { path } => Some(path),
                    _ => None,
                })
                .map(|path| {
                    // Only a file inside the folder is looked at, however a link may lead.
                    let model = model_file(scene_folder(&self.path), path).ok()?;
                    let found = std::fs::metadata(model).ok()?;
                    Some((found.len(), found.modified().ok()?))
                })
                .collect(),
            _ => Vec::new(),
        };
        Reading { text, models }
    }

    fn draw(&self, text: &str) -> Result<Picture, String> {
        // A bug in the renderer must not end the watching.
        catch_unwind(AssertUnwindSafe(|| {
            draw_scene(text, scene_folder(&self.path), Some(PREVIEW_MAX_SIDE))
        }))
        .unwrap_or_else(|_| Err("the renderer failed while drawing this scene".to_string()))
    }
}

/// Follow `path` for as long as the returned receiver, or a clone of it, is held.
fn watch_scene(path: &Path) -> watch::Receiver<SceneView> {
    let (sender, receiver) = watch::channel(SceneView::default());
    let mut watcher = SceneWatcher::new(path);
    tokio::spawn(async move {
        while !sender.is_closed() {
            let polled = tokio::task::spawn_blocking(move || {
                let change = watcher.poll();
                (watcher, change)
            });
            let Ok((returned, change)) = polled.await else {
                error!("stopped watching the scene file");
                break;
            };
            watcher = returned;
            if let Some(view) = change {
                match &view.error {
                    Some(reason) => warn!("{reason}"),
                    None => info!("drew the scene, revision {}", view.revision),
                }
                // Fails only when nobody is left to tell, which ends the loop.
                let _ = sender.send(view);
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    });
    receiver
}

/// What the routes of a scene studio share.
#[derive(Clone)]
struct SceneState {
    port: u16,
    path: Arc<Path>,
    view: watch::Receiver<SceneView>,
}

/// The routes that only a project has. A scene studio writes nothing, and says so here.
const PROJECT_ROUTES: [&str; 7] = [
    "/api/compositions",
    "/api/frame",
    "/api/project",
    "/api/project/ops",
    "/api/project/undo",
    "/api/project/redo",
    "/api/project/save",
];

const NOT_A_PROJECT: &str = "the studio is showing a 3D scene document; start it with --project \
                             <PROJECT FILE> to edit a project";

/// The routes of a studio on `port` that shows the scene file `path`, still to be guarded. Must
/// be called inside a runtime.
pub(super) fn routes(path: &Path, port: u16) -> Router {
    let mut router = Router::new()
        .route("/", get(page))
        .route("/ws", get(socket))
        .route("/api/status", get(status))
        .route("/api/scene", get(state))
        .route("/api/scene/frame.png", get(frame));
    for route in PROJECT_ROUTES {
        router = router.route(route, any(no_project));
    }
    router.with_state(SceneState {
        port,
        path: path.into(),
        view: watch_scene(path),
    })
}

/// What the page and the API are told about a view.
fn describe(view: &SceneView) -> Value {
    json!({
        "revision": view.revision,
        "error": view.error,
        "width": view.picture.as_ref().map(|picture| picture.width),
        "height": view.picture.as_ref().map(|picture| picture.height),
        "has_frame": view.picture.is_some(),
    })
}

async fn page() -> Html<&'static str> {
    Html(include_str!("scene.html"))
}

async fn status(State(scene): State<SceneState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "engine": "rust-motion",
        "version": env!("CARGO_PKG_VERSION"),
        "mode": "scene",
        "port": scene.port,
        "preview_backend": "cpu",
        "project": scene.path.display().to_string(),
        "revision": scene.view.borrow().revision,
    }))
}

async fn no_project() -> Response {
    super::error_response(StatusCode::NOT_FOUND, "scene_mode", NOT_A_PROJECT)
}

async fn state(State(scene): State<SceneState>) -> Json<Value> {
    Json(describe(&scene.view.borrow()))
}

async fn frame(State(scene): State<SceneState>) -> Response {
    let picture = scene.view.borrow().picture.clone();
    let Some(picture) = picture else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let headers = [
        (header::CONTENT_TYPE, "image/png"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    (headers, picture.png.clone()).into_response()
}

async fn socket(upgrade: WebSocketUpgrade, State(scene): State<SceneState>) -> Response {
    upgrade
        .max_message_size(MAX_REQUEST_BYTES)
        .max_frame_size(MAX_REQUEST_BYTES)
        .on_upgrade(move |socket| announce(socket, scene.view))
}

/// The answer to any message: a scene studio takes none. It returns the `request_id`, so that a
/// client editing a project does not wait for an `ack`.
fn refusal(message: &str) -> Value {
    let mut reply = json!({ "type": "error", "code": "scene_mode", "message": NOT_A_PROJECT });
    let request_id = serde_json::from_str::<Value>(message)
        .ok()
        .and_then(|mut message| message.as_object_mut()?.remove("request_id"));
    if let Some(id) = request_id {
        reply["request_id"] = id;
    }
    reply
}

/// Tell one page the current view, and then every change.
async fn announce(mut socket: WebSocket, mut scene: watch::Receiver<SceneView>) {
    scene.mark_changed();
    loop {
        let message = tokio::select! {
            changed = scene.changed() => {
                if changed.is_err() {
                    break;
                }
                let view = scene.borrow_and_update().clone();
                if view.revision == 0 {
                    continue;
                }
                let mut message = describe(&view);
                message["type"] = "scene".into();
                message
            }
            incoming = socket.recv() => match incoming {
                None | Some(Err(_) | Ok(Message::Close(_))) => break,
                Some(Ok(Message::Text(text))) => refusal(&text),
                Some(Ok(_)) => continue,
            },
        };
        if socket
            .send(Message::Text(message.to_string().into()))
            .await
            .is_err()
        {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SceneView, SceneWatcher};
    use serde_json::json;
    use std::path::{Path, PathBuf};

    fn scene(color: &str) -> String {
        json!({
            "viewport": { "width": 160, "height": 90 },
            "nodes": [ { "id": "block", "shape": { "type": "box", "size": [1.0, 1.0, 1.0] },
                         "material": { "color": color } } ]
        })
        .to_string()
    }

    fn setup(text: &str) -> (tempfile::TempDir, PathBuf, SceneWatcher) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("scene.json");
        std::fs::write(&file, text).unwrap();
        let watcher = SceneWatcher::new(&file);
        (dir, file, watcher)
    }

    fn write(file: &Path, text: &str) {
        std::fs::write(file, text).unwrap();
    }

    fn png(view: &SceneView) -> Vec<u8> {
        view.picture.as_ref().expect("a picture").png.clone()
    }

    #[test]
    fn first_poll_draws_the_file() {
        let (_dir, _file, mut watcher) = setup(&scene("#ff0000"));

        let view = watcher.poll().expect("a view");

        assert_eq!(view.revision, 1);
        assert_eq!(view.error, None);
        assert!(png(&view).starts_with(b"\x89PNG"));
        assert!(watcher.poll().is_none(), "nothing changed");
    }

    #[test]
    fn a_half_written_file_is_not_reported() {
        let (_dir, file, mut watcher) = setup(&scene("#ff0000"));
        let first = watcher.poll().unwrap();
        let next = scene("#0000ff");

        write(&file, &next[..next.len() / 2]);
        assert!(watcher.poll().is_none(), "half a file is not an error yet");
        write(&file, &next);
        let view = watcher.poll().expect("the finished file");

        assert_eq!((view.revision, view.error.as_deref()), (2, None));
        assert_ne!(png(&view), png(&first));
    }

    #[test]
    fn a_file_that_stays_broken_is_reported_and_keeps_the_picture() {
        let good = scene("#ff0000");
        let (_dir, file, mut watcher) = setup(&good);
        let first = watcher.poll().unwrap();

        write(&file, "{ not json");
        assert!(watcher.poll().is_none());
        let broken = watcher.poll().expect("the error, once it settles");

        assert_eq!(broken.revision, 2);
        let error = broken.error.as_deref().expect("an error");
        assert!(error.starts_with("[parse]"), "{error}");
        assert_eq!(png(&broken), png(&first));
        assert!(watcher.poll().is_none(), "reported once");

        write(&file, &good);
        let fixed = watcher.poll().expect("the fix");
        assert_eq!((fixed.revision, fixed.error), (3, None));
    }

    #[test]
    fn broken_at_start_then_fixed() {
        let (_dir, file, mut watcher) = setup("[]");
        assert!(watcher.poll().is_none());
        let broken = watcher.poll().expect("the error");
        assert_eq!(broken.revision, 1);
        assert!(broken.picture.is_none() && broken.error.is_some());

        write(&file, &scene("#ff0000"));
        let fixed = watcher.poll().expect("the picture");

        assert_eq!((fixed.revision, fixed.error.as_deref()), (2, None));
        assert!(fixed.picture.is_some());
    }

    #[test]
    fn a_file_replaced_by_rename_is_drawn() {
        let (dir, file, mut watcher) = setup(&scene("#ff0000"));
        let first = watcher.poll().unwrap();

        let temporary = dir.path().join("scene.json.tmp");
        write(&temporary, &scene("#0000ff"));
        std::fs::rename(&temporary, &file).unwrap();
        let view = watcher.poll().expect("the new file");

        assert_ne!(png(&view), png(&first));
    }

    #[test]
    fn a_missing_file_is_reported_and_picked_up_again() {
        let (_dir, file, mut watcher) = setup(&scene("#ff0000"));
        let first = watcher.poll().unwrap();

        std::fs::remove_file(&file).unwrap();
        assert!(watcher.poll().is_none());
        let missing = watcher.poll().expect("the error");

        let error = missing.error.as_deref().expect("an error");
        assert!(error.contains("cannot read"), "{error}");
        assert_eq!(png(&missing), png(&first));

        write(&file, &scene("#0000ff"));
        let back = watcher.poll().expect("the file again");
        assert_eq!(back.error, None);
    }

    /// A self-contained glTF of one triangle, `height` metres high.
    fn triangle(height: f32) -> String {
        use base64::Engine as _;
        let mut bytes = Vec::new();
        for value in [0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 1.0, height, 0.0f32] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
        json!({
            "asset": { "version": "2.0", "generator": format!("height {height}") },
            "buffers": [ { "byteLength": bytes.len(),
                           "uri": format!("data:application/octet-stream;base64,{data}") } ],
            "bufferViews": [ { "buffer": 0, "byteOffset": 0, "byteLength": bytes.len() } ],
            "accessors": [ { "bufferView": 0, "byteOffset": 0, "componentType": 5126,
                             "count": 3, "type": "VEC3" } ],
            "meshes": [ { "primitives": [ { "attributes": { "POSITION": 0 } } ] } ]
        })
        .to_string()
    }

    #[test]
    fn a_model_outside_the_folder_is_not_looked_at() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("shot")).unwrap();
        let file = dir.path().join("shot/scene.json");
        let outside = dir.path().join("growing.log");
        let text = json!({
            "nodes": [ { "id": "a", "shape": { "type": "gltf", "path": "../growing.log" } } ]
        });
        write(&file, &text.to_string());
        write(&outside, "a");
        let mut watcher = SceneWatcher::new(&file);
        assert!(watcher.poll().is_none());

        // It grows between the two looks: a watcher that followed it would never see the same
        // thing twice, and so would never report the error.
        write(&outside, "aa");
        let view = watcher.poll().expect("the error");

        let error = view.error.as_deref().expect("an error");
        assert!(error.starts_with("[asset]"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_out_of_the_folder_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("shot")).unwrap();
        let file = dir.path().join("shot/scene.json");
        let outside = dir.path().join("growing.log");
        std::os::unix::fs::symlink("../growing.log", dir.path().join("shot/link.glb")).unwrap();
        let text = json!({
            "nodes": [ { "id": "a", "shape": { "type": "gltf", "path": "link.glb" } } ]
        });
        write(&file, &text.to_string());
        write(&outside, "a");
        let mut watcher = SceneWatcher::new(&file);
        assert!(watcher.poll().is_none());

        write(&outside, "aa");
        let view = watcher.poll().expect("the error");

        let error = view.error.as_deref().expect("an error");
        assert!(error.contains("outside the scene's folder"), "{error}");
    }

    /// The error that two polls report, from a thread of their own: a watcher that blocks fails
    /// the test instead of hanging it.
    #[cfg(unix)]
    fn settled_error(mut watcher: SceneWatcher) -> String {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let view = watcher.poll().or_else(|| watcher.poll());
            let _ = send.send(view);
        });
        let view = receive
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the watcher is blocked")
            .expect("a view");
        view.error.expect("an error")
    }

    #[cfg(unix)]
    fn mkfifo(path: &Path) {
        let made = std::process::Command::new("mkfifo").arg(path).status();
        assert!(made.unwrap().success());
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_in_place_of_a_model_does_not_stop_the_watching() {
        let text = json!({
            "nodes": [ { "id": "a", "shape": { "type": "gltf", "path": "fifo.gltf" } } ]
        });
        let (dir, _file, watcher) = setup(&text.to_string());
        mkfifo(&dir.path().join("fifo.gltf"));

        let error = settled_error(watcher);

        assert!(error.contains("not a file"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_in_place_of_the_scene_does_not_stop_the_watching() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("scene.json");
        mkfifo(&file);

        let error = settled_error(SceneWatcher::new(&file));

        assert!(error.contains("cannot read"), "{error}");
    }

    #[test]
    fn a_model_that_arrives_or_changes_is_drawn() {
        let text = json!({
            "viewport": { "width": 160, "height": 90 },
            "nodes": [ { "id": "a", "shape": { "type": "gltf", "path": "tri.gltf" } } ]
        });
        let (dir, _file, mut watcher) = setup(&text.to_string());
        assert!(watcher.poll().is_none());
        let missing = watcher.poll().expect("the error");
        let error = missing.error.as_deref().expect("an error");
        assert!(error.starts_with("[asset]"), "{error}");

        let model = dir.path().join("tri.gltf");
        write(&model, &triangle(0.5));
        let arrived = watcher.poll().expect("the model arrived");
        assert_eq!(arrived.error, None);
        assert!(watcher.poll().is_none(), "nothing changed");

        write(&model, &triangle(2.0));
        let changed = watcher.poll().expect("the model changed");
        assert_ne!(png(&changed), png(&arrived));
    }
}
