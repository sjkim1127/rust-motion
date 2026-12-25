//! `rust-motion studio` — live project editing backend API, WebSocket preview
//! protocol (latest-wins `tiny-skia` rendering), and lightweight embedded UI.

pub mod preview;
pub mod session;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use serde::Deserialize;
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::{broadcast, Semaphore};
use tower_http::services::ServeDir;
use tracing::info;

use self::preview::{render_project_frame, PreviewCache, PreviewCacheKey, MAX_CONCURRENT_RENDERS};
use self::session::{EditOp, EditSession, SessionError, SessionSnapshot};

const BROADCAST_CAPACITY: usize = 16;

/// Shared server state for HTTP and WebSocket handlers.
#[derive(Clone)]
pub struct StudioState {
    port: u16,
    session: Arc<Mutex<EditSession>>,
    frame_cache: Arc<PreviewCache>,
    render_slots: Arc<Semaphore>,
    updates_tx: broadcast::Sender<SessionSnapshot>,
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
        }
    }

    fn snapshot(&self) -> SessionSnapshot {
        self.session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .snapshot()
    }

    fn broadcast(&self, snapshot: &SessionSnapshot) {
        let _ = self.updates_tx.send(snapshot.clone());
    }

    async fn render_cached_frame(
        &self,
        frame: u32,
        composition_override: Option<String>,
    ) -> anyhow::Result<(u64, String, Arc<Vec<u8>>, bool)> {
        let (revision, project) = {
            let guard = self
                .session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (guard.revision(), guard.project().clone())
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

        let _permit = self
            .render_slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| anyhow::anyhow!("studio render semaphore closed"))?;

        // Re-check cache after acquiring the render slot.
        if let Some(png) = self.frame_cache.get(&key) {
            return Ok((revision, label, png, true));
        }

        let png = tokio::task::spawn_blocking(move || {
            render_project_frame(&project, composition_override.as_deref(), frame)
        })
        .await??;
        let arc = Arc::new(png);
        self.frame_cache.insert(key, Arc::clone(&arc));
        Ok((revision, label, arc, false))
    }
}

#[derive(Debug, Deserialize)]
struct FrameQuery {
    frame: Option<u32>,
    composition: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApplyOpsRequest {
    ops: Vec<EditOp>,
    #[serde(default)]
    expected_revision: Option<u64>,
}

#[derive(Debug, Deserialize, Default)]
struct RevisionRequest {
    #[serde(default)]
    expected_revision: Option<u64>,
}

pub fn open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", url])
        .spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

/// Build the Axum router for `rust-motion studio` (reused by integration tests).
pub fn studio_router(state: StudioState, dist_dir: Option<&Path>) -> Router {
    let mut router = Router::new()
        .route("/ws", get(ws_handler))
        .route("/api/status", get(api_status_handler))
        .route("/api/compositions", get(api_compositions_handler))
        .route("/api/frame", get(api_frame_handler))
        .route("/api/project", get(api_get_project_handler))
        .route("/api/project/ops", post(api_apply_ops_handler))
        .route("/api/project/undo", post(api_undo_handler))
        .route("/api/project/redo", post(api_redo_handler))
        .route("/api/project/save", post(api_save_handler));

    if let Some(dir) = dist_dir {
        info!("Serving static web studio frontend from {}", dir.display());
        router = router.fallback_service(ServeDir::new(dir));
    } else {
        router = router.route("/", get(embedded_studio_html));
    }

    router.with_state(state)
}

pub async fn run_studio(port: u16, open: bool, project: Option<&Path>) -> anyhow::Result<()> {
    let session = EditSession::open(project)?;
    let state = StudioState::new(port, session);

    let dist_candidates = [
        PathBuf::from("apps/studio/dist"),
        PathBuf::from("apps/studio-web/dist"),
        PathBuf::from("dist"),
    ];
    let dist_dir = dist_candidates
        .into_iter()
        .find(|p| p.is_dir() && p.join("index.html").is_file());

    let router = studio_router(state, dist_dir.as_deref());

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let local_url = format!("http://localhost:{port}");

    println!("\n=======================================================");
    println!("  Rust Motion Studio (Live Edit API + Preview)");
    println!("=======================================================");
    println!("  • Web Studio:  {local_url}");
    println!("  • WebSocket:   ws://localhost:{port}/ws");
    println!("  • Project API: http://localhost:{port}/api/project");
    println!("  • Preview:     tiny-skia (cached, latest-wins)");
    if let Some(p) = project {
        println!("  • Loaded Project: {}", p.display());
    }
    println!("=======================================================\n");

    if open {
        info!("Opening default web browser to {local_url}");
        open_browser(&local_url);
    }

    axum::serve(listener, router).await?;
    Ok(())
}

fn session_error_response(err: SessionError) -> axum::response::Response {
    let status = match &err {
        SessionError::RevisionConflict { .. }
        | SessionError::NothingToUndo
        | SessionError::NothingToRedo => StatusCode::CONFLICT,
        SessionError::SaveFailed(_) => StatusCode::INTERNAL_SERVER_ERROR,
        SessionError::InvalidOp(_) | SessionError::Validation(_) | SessionError::NoProjectPath => {
            StatusCode::BAD_REQUEST
        }
    };
    (
        status,
        Json(serde_json::json!({
            "ok": false,
            "code": err.code(),
            "error": err.to_string(),
        })),
    )
        .into_response()
}

fn snapshot_json(snapshot: &SessionSnapshot) -> serde_json::Value {
    serde_json::json!({
        "type": "project_updated",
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

async fn api_status_handler(State(state): State<StudioState>) -> impl IntoResponse {
    let snap = state.snapshot();
    Json(serde_json::json!({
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
    Json(serde_json::json!({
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

async fn api_get_project_handler(State(state): State<StudioState>) -> impl IntoResponse {
    let snap = state.snapshot();
    Json(serde_json::json!({
        "ok": true,
        "revision": snap.revision,
        "dirty": snap.dirty,
        "can_undo": snap.can_undo,
        "can_redo": snap.can_redo,
        "undo_depth": snap.undo_depth,
        "redo_depth": snap.redo_depth,
        "project_path": snap.project_path,
        "project": snap.project,
    }))
}

async fn api_apply_ops_handler(
    State(state): State<StudioState>,
    Json(req): Json<ApplyOpsRequest>,
) -> impl IntoResponse {
    let result = state
        .session
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .apply_batch(req.ops, req.expected_revision);
    match result {
        Ok(snap) => {
            state.broadcast(&snap);
            Json(serde_json::json!({
                "ok": true,
                "revision": snap.revision,
                "dirty": snap.dirty,
                "can_undo": snap.can_undo,
                "can_redo": snap.can_redo,
                "undo_depth": snap.undo_depth,
                "redo_depth": snap.redo_depth,
                "project_path": snap.project_path,
                "project": snap.project,
            }))
            .into_response()
        }
        Err(err) => session_error_response(err),
    }
}

async fn api_undo_handler(
    State(state): State<StudioState>,
    body: Option<Json<RevisionRequest>>,
) -> impl IntoResponse {
    let expected = body.and_then(|Json(req)| req.expected_revision);
    let result = state
        .session
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .undo(expected);
    match result {
        Ok(snap) => {
            state.broadcast(&snap);
            Json(serde_json::json!({
                "ok": true,
                "revision": snap.revision,
                "dirty": snap.dirty,
                "can_undo": snap.can_undo,
                "can_redo": snap.can_redo,
                "undo_depth": snap.undo_depth,
                "redo_depth": snap.redo_depth,
                "project_path": snap.project_path,
                "project": snap.project,
            }))
            .into_response()
        }
        Err(err) => session_error_response(err),
    }
}

async fn api_redo_handler(
    State(state): State<StudioState>,
    body: Option<Json<RevisionRequest>>,
) -> impl IntoResponse {
    let expected = body.and_then(|Json(req)| req.expected_revision);
    let result = state
        .session
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .redo(expected);
    match result {
        Ok(snap) => {
            state.broadcast(&snap);
            Json(serde_json::json!({
                "ok": true,
                "revision": snap.revision,
                "dirty": snap.dirty,
                "can_undo": snap.can_undo,
                "can_redo": snap.can_redo,
                "undo_depth": snap.undo_depth,
                "redo_depth": snap.redo_depth,
                "project_path": snap.project_path,
                "project": snap.project,
            }))
            .into_response()
        }
        Err(err) => session_error_response(err),
    }
}

async fn api_save_handler(State(state): State<StudioState>) -> impl IntoResponse {
    let result = state
        .session
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .save();
    match result {
        Ok((path, revision)) => {
            let snap = state.snapshot();
            state.broadcast(&snap);
            Json(serde_json::json!({
                "ok": true,
                "path": path.display().to_string(),
                "revision": revision,
                "dirty": snap.dirty,
            }))
            .into_response()
        }
        Err(err) => session_error_response(err),
    }
}

async fn api_frame_handler(
    State(state): State<StudioState>,
    Query(query): Query<FrameQuery>,
) -> impl IntoResponse {
    let frame = query.frame.unwrap_or(0);
    match state.render_cached_frame(frame, query.composition).await {
        Ok((revision, composition, png, cached)) => Json(serde_json::json!({
            "ok": true,
            "frame": frame,
            "revision": revision,
            "composition": composition,
            "cached": cached,
            "png_base64": BASE64.encode(png.as_ref()),
        }))
        .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<StudioState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_studio_socket(socket, state))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RenderTarget {
    frame: u32,
    composition_override: Option<String>,
}

async fn send_json(socket: &mut WebSocket, value: serde_json::Value) -> bool {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .is_ok()
}

async fn handle_studio_socket(mut socket: WebSocket, state: StudioState) {
    let mut updates_rx = state.updates_tx.subscribe();
    let mut current_frame: u32 = 0;
    let mut composition_override: Option<String> = None;

    // Push the initial project snapshot and frame 0 preview.
    let initial = state.snapshot();
    if !send_json(&mut socket, snapshot_json(&initial)).await {
        return;
    }

    let mut pending_render: Option<RenderTarget> = Some(RenderTarget {
        frame: current_frame,
        composition_override: composition_override.clone(),
    });

    loop {
        if let Some(target) = pending_render.take() {
            // Kick off render while draining any newer seek/edit messages so
            // rapid scrubbing always coalesces to the latest requested frame.
            let state_clone = state.clone();
            let render_fut = tokio::spawn(async move {
                state_clone
                    .render_cached_frame(target.frame, target.composition_override)
                    .await
            });
            tokio::pin!(render_fut);

            let mut render_done = false;
            while !render_done {
                tokio::select! {
                    res = &mut render_fut => {
                        render_done = true;
                        match res {
                            Ok(Ok((revision, comp, png, cached))) => {
                                // Only emit if no newer edit/seek superseded this render.
                                if pending_render.is_none()
                                    && !send_json(
                                        &mut socket,
                                        serde_json::json!({
                                            "type": "frame",
                                            "frame": target.frame,
                                            "revision": revision,
                                            "composition": comp,
                                            "cached": cached,
                                            "data": BASE64.encode(png.as_ref()),
                                        }),
                                    )
                                    .await
                                {
                                    return;
                                }
                            }
                            Ok(Err(err)) => {
                                if !send_json(&mut socket, serde_json::json!({
                                    "type": "error",
                                    "code": "render_failed",
                                    "frame": target.frame,
                                    "message": err.to_string(),
                                })).await {
                                    return;
                                }
                            }
                            Err(err) => {
                                if !send_json(&mut socket, serde_json::json!({
                                    "type": "error",
                                    "code": "render_failed",
                                    "frame": target.frame,
                                    "message": err.to_string(),
                                })).await {
                                    return;
                                }
                            }
                        }
                    }
                    update = updates_rx.recv() => {
                        if let Ok(snap) = update {
                            if !send_json(&mut socket, snapshot_json(&snap)).await {
                                return;
                            }
                            pending_render = Some(RenderTarget {
                                frame: current_frame,
                                composition_override: composition_override.clone(),
                            });
                        }
                    }
                    msg = socket.recv() => {
                        let Some(Ok(msg)) = msg else { return; };
                        if !handle_ws_message(
                            msg,
                            &state,
                            &mut socket,
                            &mut current_frame,
                            &mut composition_override,
                            &mut pending_render,
                        ).await {
                            return;
                        }
                    }
                }
            }
            continue;
        }

        tokio::select! {
            update = updates_rx.recv() => {
                match update {
                    Ok(snap) => {
                        if !send_json(&mut socket, snapshot_json(&snap)).await {
                            return;
                        }
                        pending_render = Some(RenderTarget {
                            frame: current_frame,
                            composition_override: composition_override.clone(),
                        });
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let snap = state.snapshot();
                        if !send_json(&mut socket, snapshot_json(&snap)).await {
                            return;
                        }
                        pending_render = Some(RenderTarget {
                            frame: current_frame,
                            composition_override: composition_override.clone(),
                        });
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
            msg = socket.recv() => {
                let Some(Ok(msg)) = msg else { return; };
                if !handle_ws_message(
                    msg,
                    &state,
                    &mut socket,
                    &mut current_frame,
                    &mut composition_override,
                    &mut pending_render,
                ).await {
                    return;
                }
            }
        }
    }
}

async fn handle_ws_message(
    msg: Message,
    state: &StudioState,
    socket: &mut WebSocket,
    current_frame: &mut u32,
    composition_override: &mut Option<String>,
    pending_render: &mut Option<RenderTarget>,
) -> bool {
    let text = match msg {
        Message::Close(_) => return false,
        Message::Text(t) => t,
        _ => return true,
    };

    let json: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(err) => {
            return send_json(
                socket,
                serde_json::json!({
                    "type": "error",
                    "code": "invalid_json",
                    "message": err.to_string(),
                }),
            )
            .await;
        }
    };

    let request_id = json.get("request_id").cloned();
    let msg_type = json.get("type").and_then(|v| v.as_str());

    match msg_type {
        Some("get_project") => {
            let mut payload = snapshot_json(&state.snapshot());
            if let (Some(obj), Some(id)) = (payload.as_object_mut(), request_id) {
                obj.insert("request_id".into(), id);
            }
            send_json(socket, payload).await
        }
        Some("apply_ops") => {
            let expected = json.get("expected_revision").and_then(|v| v.as_u64());
            let ops_val = json.get("ops").cloned().unwrap_or(serde_json::json!([]));
            let ops: Vec<EditOp> = match serde_json::from_value(ops_val) {
                Ok(ops) => ops,
                Err(err) => {
                    return send_ws_error(socket, "invalid_op", &err.to_string(), request_id).await;
                }
            };
            let result = state
                .session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .apply_batch(ops, expected);
            match result {
                Ok(snap) => {
                    state.broadcast(&snap);
                    *pending_render = Some(RenderTarget {
                        frame: *current_frame,
                        composition_override: composition_override.clone(),
                    });
                    send_ws_ack(socket, snap.revision, request_id).await
                }
                Err(err) => send_ws_error(socket, err.code(), &err.to_string(), request_id).await,
            }
        }
        Some("undo") => {
            let expected = json.get("expected_revision").and_then(|v| v.as_u64());
            let result = state
                .session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .undo(expected);
            match result {
                Ok(snap) => {
                    state.broadcast(&snap);
                    *pending_render = Some(RenderTarget {
                        frame: *current_frame,
                        composition_override: composition_override.clone(),
                    });
                    send_ws_ack(socket, snap.revision, request_id).await
                }
                Err(err) => send_ws_error(socket, err.code(), &err.to_string(), request_id).await,
            }
        }
        Some("redo") => {
            let expected = json.get("expected_revision").and_then(|v| v.as_u64());
            let result = state
                .session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .redo(expected);
            match result {
                Ok(snap) => {
                    state.broadcast(&snap);
                    *pending_render = Some(RenderTarget {
                        frame: *current_frame,
                        composition_override: composition_override.clone(),
                    });
                    send_ws_ack(socket, snap.revision, request_id).await
                }
                Err(err) => send_ws_error(socket, err.code(), &err.to_string(), request_id).await,
            }
        }
        Some("save") => {
            let result = state
                .session
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .save();
            match result {
                Ok((path, revision)) => {
                    state.broadcast(&state.snapshot());
                    let mut payload = serde_json::json!({
                        "type": "saved",
                        "path": path.display().to_string(),
                        "revision": revision,
                    });
                    if let (Some(obj), Some(id)) = (payload.as_object_mut(), request_id) {
                        obj.insert("request_id".into(), id);
                    }
                    send_json(socket, payload).await
                }
                Err(err) => send_ws_error(socket, err.code(), &err.to_string(), request_id).await,
            }
        }
        Some("seek") => {
            let Some(frame) = json
                .get("frame")
                .or_else(|| json.get("seek"))
                .and_then(|v| v.as_u64())
                .and_then(|v| u32::try_from(v).ok())
            else {
                return send_ws_error(
                    socket,
                    "invalid_op",
                    "seek requires a non-negative u32 'frame'",
                    request_id,
                )
                .await;
            };
            *current_frame = frame;
            *pending_render = Some(RenderTarget {
                frame: *current_frame,
                composition_override: composition_override.clone(),
            });
            true
        }
        _ => {
            // Backward-compatible legacy seek / composition override payload:
            // `{ "seek": 42, "composition": "HelloWorld" }`
            let mut changed = false;
            if let Some(seek) = json
                .get("seek")
                .and_then(|v| v.as_u64())
                .and_then(|v| u32::try_from(v).ok())
            {
                *current_frame = seek;
                changed = true;
            }
            if let Some(comp_val) = json.get("composition") {
                if comp_val.is_null() {
                    *composition_override = None;
                    changed = true;
                } else if let Some(comp) = comp_val.as_str() {
                    *composition_override = Some(comp.to_string());
                    changed = true;
                }
            }
            if changed {
                *pending_render = Some(RenderTarget {
                    frame: *current_frame,
                    composition_override: composition_override.clone(),
                });
            }
            true
        }
    }
}

async fn send_ws_ack(
    socket: &mut WebSocket,
    revision: u64,
    request_id: Option<serde_json::Value>,
) -> bool {
    let mut payload = serde_json::json!({
        "type": "ack",
        "revision": revision,
    });
    if let (Some(obj), Some(id)) = (payload.as_object_mut(), request_id) {
        obj.insert("request_id".into(), id);
    }
    send_json(socket, payload).await
}

async fn send_ws_error(
    socket: &mut WebSocket,
    code: &str,
    message: &str,
    request_id: Option<serde_json::Value>,
) -> bool {
    let mut payload = serde_json::json!({
        "type": "error",
        "code": code,
        "message": message,
    });
    if let (Some(obj), Some(id)) = (payload.as_object_mut(), request_id) {
        obj.insert("request_id".into(), id);
    }
    send_json(socket, payload).await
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
  </style>
</head>
<body>
  <header>
    <b>Rust Motion Studio · Live Edit API</b>
    <span id="rev" style="font-size:0.8rem;color:var(--muted);">rev 0</span>
  </header>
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
    const ws = new WebSocket(`ws://${{location.host}}/ws`);
    const img = document.getElementById('preview-image');
    const scrubber = document.getElementById('scrubber');
    const counter = document.getElementById('frame-counter');
    const revEl = document.getElementById('rev');
    const projectEl = document.getElementById('project-json');
    const playBtn = document.getElementById('play-btn');
    let maxFrame = {max_frame};
    let timer = null;
    ws.onmessage = (e) => {{
      const msg = JSON.parse(e.data);
      if (msg.type === 'frame' && msg.data) {{
        img.src = 'data:image/png;base64,' + msg.data;
        counter.textContent = `Frame: ${{msg.frame}} / ${{maxFrame}}`;
        scrubber.value = msg.frame;
      }} else if (msg.type === 'project_updated') {{
        revEl.textContent = `rev ${{msg.revision}}${{msg.dirty ? ' *' : ''}}`;
        maxFrame = Math.max(0, (msg.project?.settings?.duration || 1) - 1);
        scrubber.max = maxFrame;
        projectEl.textContent = JSON.stringify(msg.project, null, 2);
      }}
    }};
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
