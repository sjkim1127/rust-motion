//! `rust-motion studio`: a local web server in one of two modes, settled by what `--project`
//! holds when it starts. `rust-motion mcp` runs the same server next to an MCP server on the
//! same session.
//!
//! - A **project** (or no file) is edited live: a REST and a WebSocket protocol, `tiny-skia`
//!   previews and an embedded page.
//! - A **3D scene document** is followed and drawn again on every save; nothing is written.
//!
//! Every route of both modes is behind the same `Host` and `Origin` check. The protocols are
//! described in `docs/user-guide/cli.md`.

mod guard;
mod mcp;
mod preview;
mod scene;
pub mod session;
mod socket;
mod source;
#[cfg(test)]
mod tests;

pub use mcp::run_mcp;

use axum::{
    body::Bytes,
    extract::{rejection::QueryRejection, DefaultBodyLimit, FromRequest, Query, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware,
    response::{Html, IntoResponse, Response},
    routing::{any, get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use rust_motion_project::Project;
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::sync::{broadcast, Semaphore};
use tower_http::services::ServeDir;
use tracing::info;

use self::preview::{render_project_frame, PreviewCache, PreviewCacheKey, MAX_CONCURRENT_RENDERS};
use self::session::{EditOp, EditSession, SessionError, SessionSnapshot, MAX_PROJECT_BYTES};
use self::source::Source;

/// Updates a slow client can fall behind before the oldest are skipped. The newest is kept.
const BROADCAST_CAPACITY: usize = 4;

/// Largest HTTP body or WebSocket message: a whole project and the operation around it.
const MAX_REQUEST_BYTES: usize = MAX_PROJECT_BYTES + (1 << 20);

/// Renders one preview frame to PNG bytes. Replaced by tests that need to control when a
/// render finishes.
type Renderer = Arc<dyn Fn(&Project, Option<&str>, u32) -> anyhow::Result<Vec<u8>> + Send + Sync>;

/// The revision, composition and PNG of a preview frame, and whether it came from the cache.
type RenderedFrame = (u64, String, Arc<Vec<u8>>, bool);

/// Shared server state for HTTP and WebSocket handlers.
#[derive(Clone)]
pub struct StudioState {
    port: u16,
    session: Arc<Mutex<EditSession>>,
    frame_cache: Arc<PreviewCache>,
    render_slots: Arc<Semaphore>,
    updates_tx: broadcast::Sender<Arc<SessionSnapshot>>,
    renderer: Renderer,
    /// Called for every published update.
    #[cfg(test)]
    publish_probe: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl StudioState {
    pub fn new(port: u16, session: EditSession) -> Self {
        let slots = std::thread::available_parallelism()
            .map_or(1, std::num::NonZeroUsize::get)
            .min(MAX_CONCURRENT_RENDERS);
        let (updates_tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        Self {
            port,
            session: Arc::new(Mutex::new(session)),
            frame_cache: Arc::new(PreviewCache::new()),
            render_slots: Arc::new(Semaphore::new(slots)),
            updates_tx,
            renderer: Arc::new(render_project_frame),
            #[cfg(test)]
            publish_probe: None,
        }
    }

    fn lock(&self) -> MutexGuard<'_, EditSession> {
        self.session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn snapshot(&self) -> SessionSnapshot {
        self.lock().snapshot()
    }

    /// The current state and every update published after it.
    fn subscribe(&self) -> (SessionSnapshot, broadcast::Receiver<Arc<SessionSnapshot>>) {
        let session = self.lock();
        (session.snapshot(), self.updates_tx.subscribe())
    }

    /// Send an update to every socket. The caller holds the session lock, so that updates are
    /// queued in the order of their revisions.
    fn publish(&self, snapshot: Arc<SessionSnapshot>) {
        #[cfg(test)]
        if let Some(probe) = &self.publish_probe {
            probe();
        }
        // Fails only when no socket is connected.
        let _ = self.updates_tx.send(snapshot);
    }

    /// Apply a change to the session and publish the result.
    fn edit(
        &self,
        change: impl FnOnce(&mut EditSession) -> Result<SessionSnapshot, SessionError>,
    ) -> Result<Arc<SessionSnapshot>, SessionError> {
        let mut session = self.lock();
        let snapshot = Arc::new(change(&mut session)?);
        self.publish(Arc::clone(&snapshot));
        Ok(snapshot)
    }

    /// Save the project and publish that it is no longer dirty.
    fn save(
        &self,
        expected_revision: Option<u64>,
        force: bool,
    ) -> Result<(PathBuf, u64), SessionError> {
        let mut session = self.lock();
        let saved = session.save(expected_revision, force)?;
        self.publish(Arc::new(session.snapshot()));
        Ok(saved)
    }

    async fn render_cached_frame(
        &self,
        frame: u32,
        composition_override: Option<String>,
    ) -> anyhow::Result<RenderedFrame> {
        let (revision, project) = {
            let session = self.lock();
            (session.revision(), session.project().clone())
        };
        let label = composition_override
            .clone()
            .unwrap_or_else(|| project.composition.clone());
        let key = PreviewCacheKey {
            revision,
            composition_override: composition_override.clone(),
            frame,
            width: project.settings.width.max(1),
            height: project.settings.height.max(1),
        };
        if let Some(png) = self.frame_cache.get(&key) {
            return Ok((revision, label, png, true));
        }

        let permit = self
            .render_slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| anyhow::anyhow!("studio render semaphore closed"))?;

        // Re-check cache after acquiring the render slot.
        if let Some(png) = self.frame_cache.get(&key) {
            return Ok((revision, label, png, true));
        }

        let renderer = Arc::clone(&self.renderer);
        let cache = Arc::clone(&self.frame_cache);
        // A blocking task runs to its end even when the request that started it is dropped, so
        // it holds the permit and fills the cache itself.
        let png = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let png = Arc::new(renderer(&project, composition_override.as_deref(), frame)?);
            cache.insert(key, Arc::clone(&png));
            anyhow::Ok(png)
        })
        .await??;
        Ok((revision, label, png, false))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FrameQuery {
    frame: Option<u32>,
    composition: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyOpsRequest {
    ops: Vec<Value>,
    #[serde(default)]
    expected_revision: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RevisionRequest {
    #[serde(default)]
    expected_revision: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveRequest {
    #[serde(default)]
    expected_revision: Option<u64>,
    #[serde(default)]
    force: bool,
}

/// A JSON object in a request body, parsed strictly. No body means `{}`.
struct Body<T>(T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for Body<T> {
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<Self, Response> {
        let json = is_json(request.headers());
        let bytes = Bytes::from_request(request, state)
            .await
            .map_err(|err| error_response(err.status(), "invalid_request", &err.body_text()))?;
        let source: &[u8] = if bytes.is_empty() {
            b"{}"
        } else if json {
            &bytes
        } else {
            return Err(error_response(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "invalid_request",
                "send the body as Content-Type: application/json",
            ));
        };
        serde_json::from_slice(source)
            .and_then(from_object)
            .map(Body)
            .map_err(|err| {
                error_response(StatusCode::BAD_REQUEST, "invalid_request", &err.to_string())
            })
    }
}

/// Parse a request, message or operation, all of which are JSON objects. serde would also
/// read a struct from an array, taking the fields in the order they are declared.
fn from_object<T: DeserializeOwned>(value: Value) -> Result<T, serde_json::Error> {
    if !value.is_object() {
        return Err(serde::de::Error::custom("expected a JSON object"));
    }
    serde_json::from_value(value)
}

fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
}

/// Parse the operations of a batch, naming the one that is wrong.
fn parse_ops(ops: Vec<Value>) -> Result<Vec<EditOp>, SessionError> {
    ops.into_iter()
        .enumerate()
        .map(|(index, op)| {
            from_object(op).map_err(|err| SessionError::InvalidOp(format!("ops[{index}]: {err}")))
        })
        .collect()
}

pub fn open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = detached(Command::new("open").arg(url)).spawn();
    #[cfg(target_os = "windows")]
    let _ = detached(Command::new("cmd").args(["/C", "start", url])).spawn();
    #[cfg(target_os = "linux")]
    let _ = detached(Command::new("xdg-open").arg(url)).spawn();
}

/// Gives a program none of our stdio: `rust-motion mcp` speaks its protocol there, and what a
/// started browser inherits it can write into, read from or hold open.
fn detached(command: &mut Command) -> &mut Command {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
}

/// Build the Axum router of the studio's project mode (reused by integration tests).
///
/// Every route, including static files, refuses requests that a web page from elsewhere could
/// have made: see [the trust model](https://github.com/rust-motion/rust-motion/blob/main/docs/user-guide/cli.md#trust-model).
pub fn studio_router(state: StudioState, dist_dir: Option<&Path>) -> Router {
    let mut router = Router::new()
        .route("/ws", get(socket::ws_handler))
        .route("/api/status", get(api_status_handler))
        .route("/api/compositions", get(api_compositions_handler))
        .route("/api/frame", get(api_frame_handler))
        .route("/api/project", get(api_get_project_handler))
        .route("/api/project/ops", post(api_apply_ops_handler))
        .route("/api/project/undo", post(api_undo_handler))
        .route("/api/project/redo", post(api_redo_handler))
        .route("/api/project/save", post(api_save_handler))
        // Named, so that a client that expects a scene learns why there is none.
        .route("/api/scene", any(no_scene_handler))
        .route("/api/scene/frame.png", any(no_scene_handler));

    if let Some(dir) = dist_dir {
        info!("Serving static web studio frontend from {}", dir.display());
        router = router.fallback_service(ServeDir::new(dir));
    } else {
        router = router.route("/", get(embedded_studio_html));
    }

    guarded(router.with_state(state))
}

/// What every route of either mode goes through: the request size limit and the trust model.
fn guarded(router: Router) -> Router {
    router
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
        .layer(middleware::from_fn(guard::require_local_caller))
}

/// Run the studio on `127.0.0.1:port` until it fails. Port 0 picks a free port.
///
/// # Errors
///
/// Fails before anything is served when `project` cannot be opened, and afterwards when the port
/// cannot be bound or the server stops.
pub async fn run_studio(port: u16, open: bool, project: Option<&Path>) -> anyhow::Result<()> {
    let source = Source::open(project)?;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let port = listener.local_addr()?.port();
    let local_url = format!("http://localhost:{port}");

    println!("\n=======================================================");
    match &source {
        Source::Project(_) => {
            println!("  Rust Motion Studio (Live Edit API + Preview)");
            println!("=======================================================");
            println!("  • Web Studio:  {local_url}");
            println!("  • WebSocket:   ws://localhost:{port}/ws");
            println!("  • Project API: http://localhost:{port}/api/project");
            println!("  • Preview:     tiny-skia (cached, latest-wins)");
            if let Some(p) = project {
                println!("  • Loaded Project: {}", p.display());
            }
        }
        Source::Scene(path) => {
            println!("  Rust Motion Studio (3D Scene Preview)");
            println!("=======================================================");
            println!("  • Web Studio:  {local_url}");
            println!("  • Scene API:   http://localhost:{port}/api/scene");
            println!(
                "  • 3D scene:    {} (CPU preview, redrawn on every save)",
                path.display()
            );
        }
    }
    println!("=======================================================\n");

    if open {
        info!("Opening default web browser to {local_url}");
        open_browser(&local_url);
    }

    serve(listener, source).await
}

/// Serve the studio on `listener` until it fails, as `rust-motion studio` does.
///
/// # Errors
///
/// Fails before anything is served when `project` cannot be opened (it is missing, cannot be
/// read, is neither a project nor a 3D scene document, or is an invalid project), and afterwards
/// when the listener has no address or the server stops.
pub async fn serve_studio(
    listener: tokio::net::TcpListener,
    project: Option<&Path>,
) -> anyhow::Result<()> {
    serve(listener, Source::open(project)?).await
}

async fn serve(listener: tokio::net::TcpListener, source: Source) -> anyhow::Result<()> {
    let port = listener.local_addr()?.port();
    let router = match source {
        Source::Project(session) => {
            let dist_candidates = [
                PathBuf::from("apps/studio/dist"),
                PathBuf::from("apps/studio-web/dist"),
                PathBuf::from("dist"),
            ];
            let dist_dir = dist_candidates
                .into_iter()
                .find(|p| p.is_dir() && p.join("index.html").is_file());
            studio_router(StudioState::new(port, *session), dist_dir.as_deref())
        }
        Source::Scene(path) => guarded(scene::routes(&path, port)),
    };
    axum::serve(listener, router).await?;
    Ok(())
}

async fn no_scene_handler() -> Response {
    error_response(
        StatusCode::NOT_FOUND,
        "project_mode",
        "the studio is editing a project; start it with --project <SCENE DOCUMENT> to show a 3D \
         scene",
    )
}

fn error_response(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({ "ok": false, "code": code, "error": message })),
    )
        .into_response()
}

fn session_error_response(err: SessionError) -> Response {
    let status = match &err {
        SessionError::RevisionConflict { .. }
        | SessionError::NothingToUndo
        | SessionError::NothingToRedo
        | SessionError::FileChanged(_) => StatusCode::CONFLICT,
        SessionError::SaveFailed(_) => StatusCode::INTERNAL_SERVER_ERROR,
        SessionError::InvalidOp(_)
        | SessionError::Validation(_)
        | SessionError::LimitExceeded(_)
        | SessionError::NoProjectPath => StatusCode::BAD_REQUEST,
    };
    error_response(status, err.code(), &err.to_string())
}

/// The fields of a snapshot, shared by REST responses and `project_updated` messages.
fn project_json(snapshot: &SessionSnapshot) -> Value {
    json!({
        "revision": snapshot.revision,
        "dirty": snapshot.dirty,
        "can_undo": snapshot.can_undo,
        "can_redo": snapshot.can_redo,
        "undo_depth": snapshot.undo_depth,
        "redo_depth": snapshot.redo_depth,
        "project_path": snapshot.project_path,
        "project": snapshot.project,
    })
}

fn snapshot_json(snapshot: &SessionSnapshot) -> Value {
    let mut message = project_json(snapshot);
    message["type"] = "project_updated".into();
    message
}

fn project_response(snapshot: &SessionSnapshot) -> Response {
    let mut body = project_json(snapshot);
    body["ok"] = true.into();
    Json(body).into_response()
}

fn edit_response(result: Result<Arc<SessionSnapshot>, SessionError>) -> Response {
    match result {
        Ok(snapshot) => project_response(&snapshot),
        Err(err) => session_error_response(err),
    }
}

async fn api_status_handler(State(state): State<StudioState>) -> impl IntoResponse {
    let snap = state.snapshot();
    Json(json!({
        "ok": true,
        "engine": "rust-motion",
        "version": env!("CARGO_PKG_VERSION"),
        "mode": "hybrid",
        "port": state.port,
        "preview_backend": "tiny-skia",
        "project": snap.project_path,
        "revision": snap.revision,
        "dirty": snap.dirty,
        "can_undo": snap.can_undo,
        "can_redo": snap.can_redo,
        "backends": {
            "native": "active (tiny-skia)",
            "browser": "optional (Chromium worker)",
        }
    }))
}

async fn api_compositions_handler() -> impl IntoResponse {
    let registry = crate::built_in_registry();
    let native_compositions: Vec<String> = registry.ids().into_iter().map(str::to_string).collect();
    Json(json!({
        "ok": true,
        "native": native_compositions,
        "edit_ops": [
            "set_composition",
            "set_props",
            "patch_props",
            "update_settings",
            "add_track",
            "remove_track",
            "add_clip",
            "update_clip",
            "move_clip",
            "remove_clip",
            "upsert_event",
            "remove_event",
            "replace_project"
        ]
    }))
}

async fn api_get_project_handler(State(state): State<StudioState>) -> Response {
    project_response(&state.snapshot())
}

async fn api_apply_ops_handler(
    State(state): State<StudioState>,
    Body(req): Body<ApplyOpsRequest>,
) -> Response {
    edit_response(
        parse_ops(req.ops)
            .and_then(|ops| state.edit(|session| session.apply_batch(ops, req.expected_revision))),
    )
}

async fn api_undo_handler(
    State(state): State<StudioState>,
    Body(req): Body<RevisionRequest>,
) -> Response {
    edit_response(state.edit(|session| session.undo(req.expected_revision)))
}

async fn api_redo_handler(
    State(state): State<StudioState>,
    Body(req): Body<RevisionRequest>,
) -> Response {
    edit_response(state.edit(|session| session.redo(req.expected_revision)))
}

async fn api_save_handler(
    State(state): State<StudioState>,
    Body(req): Body<SaveRequest>,
) -> Response {
    match state.save(req.expected_revision, req.force) {
        Ok((path, revision)) => Json(json!({
            "ok": true,
            "path": path.display().to_string(),
            "revision": revision,
            "dirty": false,
        }))
        .into_response(),
        Err(err) => session_error_response(err),
    }
}

async fn api_frame_handler(
    State(state): State<StudioState>,
    query: Result<Query<FrameQuery>, QueryRejection>,
) -> Response {
    let Query(query) = match query {
        Ok(query) => query,
        Err(err) => {
            return error_response(err.status(), "invalid_request", &err.body_text());
        }
    };
    let frame = query.frame.unwrap_or(0);
    match state.render_cached_frame(frame, query.composition).await {
        Ok((revision, composition, png, cached)) => Json(json!({
            "ok": true,
            "frame": frame,
            "revision": revision,
            "composition": composition,
            "cached": cached,
            "png_base64": BASE64.encode(png.as_ref()),
        }))
        .into_response(),
        Err(err) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "render_failed",
            &err.to_string(),
        ),
    }
}

async fn embedded_studio_html(State(state): State<StudioState>) -> Html<String> {
    let port = state.port;
    let snap = state.snapshot();
    let max_frame = snap.project.settings.duration.saturating_sub(1);
    Html(format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8"/>
  <meta name="viewport" content="width=device-width, initial-scale=1.0"/>
  <title>Rust Motion Studio — Live Edit API</title>
  <style>
    :root {{ --bg:#090a0f; --panel:#13151f; --border:#232738; --accent:#f97316; --text:#f1f5f9; --muted:#94a3b8; }}
    * {{ box-sizing:border-box; margin:0; padding:0; }}
    body {{ background:var(--bg); color:var(--text); font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif; display:flex; flex-direction:column; height:100vh; }}
    header {{ height:50px; border-bottom:1px solid var(--border); background:var(--panel); display:flex; align-items:center; justify-content:space-between; padding:0 18px; }}
    main {{ flex:1; display:flex; overflow:hidden; }}
    .viewport {{ flex:1; display:flex; flex-direction:column; align-items:center; justify-content:center; padding:18px; gap:12px; }}
    #preview-image {{ max-width:960px; width:100%; aspect-ratio:16/9; object-fit:contain; background:#000; border:1px solid var(--border); border-radius:10px; }}
    .timeline {{ width:100%; max-width:960px; background:var(--panel); border:1px solid var(--border); border-radius:8px; padding:10px 14px; display:flex; flex-direction:column; gap:8px; }}
    .row {{ display:flex; align-items:center; justify-content:space-between; gap:8px; }}
    .btn {{ background:var(--panel); border:1px solid var(--border); color:var(--text); padding:5px 12px; border-radius:6px; cursor:pointer; font-size:0.8rem; }}
    .btn:hover {{ border-color:var(--accent); color:var(--accent); }}
    input[type=range] {{ width:100%; accent-color:var(--accent); }}
    .sidebar {{ width:320px; border-left:1px solid var(--border); background:var(--panel); padding:16px; display:flex; flex-direction:column; gap:12px; overflow:auto; }}
    pre {{ background:#090b12; border:1px solid var(--border); border-radius:6px; padding:8px; font-size:0.72rem; color:#cbd5e1; overflow:auto; max-height:360px; }}
    #lost {{ background:#7f1d1d; color:#fee2e2; padding:8px 18px; font-size:0.85rem; }}
    button:disabled, input:disabled {{ opacity:0.4; cursor:default; }}
  </style>
</head>
<body>
  <header>
    <b>Rust Motion Studio · Live Edit API</b>
    <span id="rev" style="font-size:0.8rem;color:var(--muted);">rev 0</span>
  </header>
  <div id="lost" role="alert" hidden>The connection to the server is lost. What is shown may be out of date, and nothing done here reaches the project. Once the server runs again, open the address it gives.</div>
  <main>
    <div class="viewport">
      <img id="preview-image" src="/api/frame?frame=0" alt="Preview"/>
      <div class="timeline">
        <div class="row">
          <div>
            <button class="btn" id="play-btn">▶ Play</button>
            <button class="btn" id="undo-btn">Undo</button>
            <button class="btn" id="redo-btn">Redo</button>
          </div>
          <span id="frame-counter" style="font-family:monospace;font-size:0.82rem;">Frame: 0 / {max_frame}</span>
        </div>
        <input type="range" id="scrubber" min="0" max="{max_frame}" value="0"/>
      </div>
    </div>
    <div class="sidebar">
      <div style="font-size:0.8rem;color:var(--muted);">API: <code>GET/POST /api/project/*</code> · <code>ws://localhost:{port}/ws</code></div>
      <pre id="project-json"></pre>
    </div>
  </main>
  <script>
    let ws;
    const img = document.getElementById('preview-image');
    const scrubber = document.getElementById('scrubber');
    const counter = document.getElementById('frame-counter');
    const revEl = document.getElementById('rev');
    const projectEl = document.getElementById('project-json');
    const playBtn = document.getElementById('play-btn');
    let maxFrame = {max_frame};
    let timer = null;
    // A studio that is restarted is heard from only over a new socket.
    function connect() {{
      ws = new WebSocket(`ws://${{location.host}}/ws`);
      ws.onopen = () => {{
        document.querySelectorAll('button, input').forEach((control) => control.disabled = false);
        document.getElementById('lost').hidden = true;
      }};
      ws.onclose = () => {{
        clearInterval(timer);
        timer = null;
        playBtn.textContent = '▶ Play';
        document.querySelectorAll('button, input').forEach((control) => control.disabled = true);
        document.getElementById('lost').hidden = false;
        setTimeout(connect, 1000);
      }};
      ws.onmessage = (e) => {{
        const msg = JSON.parse(e.data);
        if (msg.type === 'frame' && msg.data) {{
          img.src = 'data:image/png;base64,' + msg.data;
          counter.textContent = `Frame: ${{msg.frame}} / ${{maxFrame}}`;
          scrubber.value = msg.frame;
        }} else if (msg.type === 'scene') {{
          // The studio was restarted on a 3D scene document.
          location.reload();
        }} else if (msg.type === 'project_updated') {{
          revEl.textContent = `rev ${{msg.revision}}${{msg.dirty ? ' *' : ''}}`;
          maxFrame = Math.max(0, (msg.project?.settings?.duration || 1) - 1);
          scrubber.max = maxFrame;
          projectEl.textContent = JSON.stringify(msg.project, null, 2);
        }}
      }};
    }}
    connect();
    scrubber.addEventListener('input', (e) => {{
      if (ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify({{ type: 'seek', frame: Number(e.target.value) }}));
    }});
    document.getElementById('undo-btn').addEventListener('click', () => {{
      if (ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify({{ type: 'undo' }}));
    }});
    document.getElementById('redo-btn').addEventListener('click', () => {{
      if (ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify({{ type: 'redo' }}));
    }});
    playBtn.addEventListener('click', () => {{
      if (timer) {{ clearInterval(timer); timer = null; playBtn.textContent = '▶ Play'; return; }}
      playBtn.textContent = '⏸ Pause';
      timer = setInterval(() => {{
        const next = (Number(scrubber.value) + 1) % (maxFrame + 1);
        if (ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify({{ type: 'seek', frame: next }}));
      }}, 33);
    }});
  </script>
</body>
</html>
"#
    ))
}
