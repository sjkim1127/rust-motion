//! Integration tests for `rust-motion studio` live project editing REST and WebSocket APIs.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use clap::CommandFactory;
use futures_util::{SinkExt, StreamExt};
use reqwest::{header, StatusCode};
use rust_motion_cli::studio::{
    session::{default_project, EditOp, EditSession},
    studio_router, StudioState,
};
use rust_motion_cli::Cli;
use rust_motion_project::Project;
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Error as WsError, Message as WsMessage},
    MaybeTlsStream, WebSocketStream,
};

async fn spawn_studio(
    project_path: Option<std::path::PathBuf>,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let mut project = default_project();
    project.settings.width = 160;
    project.settings.height = 90;
    project.settings.duration = 60;
    let session = EditSession::new(project, project_path).expect("valid default project");
    let state = StudioState::new(0, session);
    let app = studio_router(state, None);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (addr, handle)
}

async fn recv_json<S>(ws: &mut S) -> Value
where
    S: StreamExt<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timed out waiting for WS message")
            .expect("WS stream ended")
            .expect("WS error");
        if let WsMessage::Text(text) = msg {
            return serde_json::from_str(&text).expect("valid JSON WS payload");
        }
    }
}

async fn recv_until<S, F>(ws: &mut S, mut pred: F) -> Value
where
    S: StreamExt<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>> + Unpin,
    F: FnMut(&Value) -> bool,
{
    for _ in 0..20 {
        let v = recv_json(ws).await;
        if pred(&v) {
            return v;
        }
    }
    panic!("did not receive matching WS message within 20 frames");
}

#[tokio::test]
async fn rest_live_edit_lifecycle_cache_and_save() {
    let dir = tempfile::tempdir().unwrap();
    let project_path = dir.path().join("live.rust_motion.json");
    let (addr, server) = spawn_studio(Some(project_path.clone())).await;
    let base = format!("http://{addr}");
    let client = reqwest::Client::new();

    // 1. Initial status & project
    let status: Value = client
        .get(format!("{base}/api/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["ok"], true);
    assert_eq!(status["preview_backend"], "tiny-skia");
    assert_eq!(status["revision"], 0);
    assert_eq!(status["dirty"], false);

    // 2. Atomic batch edit
    let edited: Value = client
        .post(format!("{base}/api/project/ops"))
        .json(&json!({
            "expected_revision": 0,
            "ops": [
                { "op": "add_track", "id": "main" },
                {
                    "op": "add_clip",
                    "track_id": "main",
                    "clip": {
                        "id": "intro",
                        "composition": "HelloWorld",
                        "start": 0,
                        "duration": 30,
                        "props": { "title": "Draft" }
                    }
                },
                {
                    "op": "update_clip",
                    "track_id": "main",
                    "clip_id": "intro",
                    "start": 5,
                    "props_patch": { "title": "Live!" }
                },
                { "op": "upsert_event", "id": "beat", "frame": 15 }
            ]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(edited["ok"], true);
    assert_eq!(edited["revision"], 1);
    assert_eq!(edited["dirty"], true);
    assert_eq!(edited["can_undo"], true);
    assert_eq!(edited["project"]["tracks"][0]["clips"][0]["start"], 5);
    assert_eq!(
        edited["project"]["tracks"][0]["clips"][0]["props"]["title"],
        "Live!"
    );

    // 3. Stale expected_revision -> 409 Conflict
    let conflict = client
        .post(format!("{base}/api/project/ops"))
        .json(&json!({
            "expected_revision": 0,
            "ops": [{ "op": "add_track", "id": "stale" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status(), reqwest::StatusCode::CONFLICT);
    let conflict_body: Value = conflict.json().await.unwrap();
    assert_eq!(conflict_body["code"], "conflict");

    // 4. Invalid batch rolls back atomically -> 400 Bad Request
    let invalid = client
        .post(format!("{base}/api/project/ops"))
        .json(&json!({
            "ops": [
                { "op": "add_track", "id": "should_rollback" },
                { "op": "update_settings", "duration": 0 }
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), reqwest::StatusCode::BAD_REQUEST);
    let current: Value = client
        .get(format!("{base}/api/project"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(current["revision"], 1);
    assert_eq!(current["project"]["tracks"].as_array().unwrap().len(), 1);

    // 5. Frame preview cache hit & revision invalidation
    let f1: Value = client
        .get(format!("{base}/api/frame?frame=10"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(f1["ok"], true);
    assert_eq!(f1["revision"], 1);
    assert_eq!(f1["cached"], false);
    assert!(!f1["png_base64"].as_str().unwrap().is_empty());

    let f2: Value = client
        .get(format!("{base}/api/frame?frame=10"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(f2["cached"], true);
    assert_eq!(f1["png_base64"], f2["png_base64"]);

    // 6. Undo / Redo invalidates cached revision
    let undone: Value = client
        .post(format!("{base}/api/project/undo"))
        .json(&json!({ "expected_revision": 1 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(undone["revision"], 2);
    assert_eq!(undone["can_redo"], true);
    assert!(undone["project"]["tracks"].as_array().unwrap().is_empty());

    let f3: Value = client
        .get(format!("{base}/api/frame?frame=10"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(f3["revision"], 2);
    assert_eq!(f3["cached"], false);

    let redone: Value = client
        .post(format!("{base}/api/project/redo"))
        .json(&json!({ "expected_revision": 2 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(redone["revision"], 3);
    assert_eq!(redone["project"]["tracks"].as_array().unwrap().len(), 1);

    // 7. Atomic save persists valid project file
    let saved: Value = client
        .post(format!("{base}/api/project/save"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(saved["ok"], true);
    assert_eq!(saved["dirty"], false);
    assert_eq!(saved["revision"], 3);
    let on_disk = Project::load(&project_path).unwrap();
    assert_eq!(on_disk.tracks.len(), 1);
    assert_eq!(on_disk.tracks[0].clips[0].start, 5);
    assert_eq!(on_disk.events.len(), 1);

    server.abort();
}

#[tokio::test]
async fn websocket_broadcasts_live_edits_and_frames_to_all_clients() {
    let dir = tempfile::tempdir().unwrap();
    let project_path = dir.path().join("ws.rust_motion.json");
    let (addr, server) = spawn_studio(Some(project_path.clone())).await;
    let url = format!("ws://{addr}/ws");

    let (mut ws_a, _) = connect_async(&url).await.unwrap();
    let (mut ws_b, _) = connect_async(&url).await.unwrap();

    // Both clients receive initial project snapshot and frame 0
    let init_a = recv_until(&mut ws_a, |v| v["type"] == "project_updated").await;
    assert_eq!(init_a["revision"], 0);
    let init_b = recv_until(&mut ws_b, |v| v["type"] == "project_updated").await;
    assert_eq!(init_b["revision"], 0);
    let _ = recv_until(&mut ws_a, |v| v["type"] == "frame" && v["revision"] == 0).await;
    let _ = recv_until(&mut ws_b, |v| v["type"] == "frame" && v["revision"] == 0).await;

    // Client A mutates the project
    ws_a.send(WsMessage::Text(
        json!({
            "type": "apply_ops",
            "request_id": "edit-1",
            "expected_revision": 0,
            "ops": [
                { "op": "patch_props", "patch": { "title": "From WS" } }
            ]
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();

    let ack = recv_until(&mut ws_a, |v| {
        v["type"] == "ack" && v["request_id"] == "edit-1"
    })
    .await;
    assert_eq!(ack["revision"], 1);

    // Client B automatically receives the update and re-rendered frame at revision 1
    let update_b = recv_until(&mut ws_b, |v| {
        v["type"] == "project_updated" && v["revision"] == 1
    })
    .await;
    assert_eq!(update_b["project"]["props"]["title"], "From WS");
    let frame_b = recv_until(&mut ws_b, |v| v["type"] == "frame" && v["revision"] == 1).await;
    assert!(!frame_b["data"].as_str().unwrap().is_empty());

    // Client A saves via WS
    ws_a.send(WsMessage::Text(
        json!({ "type": "save", "request_id": "save-1" })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let saved = recv_until(&mut ws_a, |v| {
        v["type"] == "saved" && v["request_id"] == "save-1"
    })
    .await;
    assert_eq!(saved["revision"], 1);
    assert!(project_path.exists());

    // Legacy seek message still works
    ws_a.send(WsMessage::Text(json!({ "seek": 7 }).to_string().into()))
        .await
        .unwrap();
    let seek_frame = recv_until(&mut ws_a, |v| v["type"] == "frame" && v["frame"] == 7).await;
    assert_eq!(seek_frame["revision"], 1);

    server.abort();
}

// ---- helpers for the tests below ----

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn small_project() -> Project {
    let mut project = default_project();
    project.settings.width = 160;
    project.settings.height = 90;
    project.settings.duration = 60;
    project
}

/// A studio opened on a project file, as `rust-motion studio --project` opens it.
struct Studio {
    addr: SocketAddr,
    server: tokio::task::JoinHandle<()>,
    path: PathBuf,
    _dir: tempfile::TempDir,
}

impl Drop for Studio {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Studio {
    async fn open() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.rust_motion.json");
        small_project().save(&path).unwrap();
        Self::serve(dir, path).await
    }

    async fn serve(dir: tempfile::TempDir, path: PathBuf) -> Self {
        let session = EditSession::open(Some(&path)).unwrap();
        let app = studio_router(StudioState::new(0, session), None);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            addr,
            server,
            path,
            _dir: dir,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    async fn get(&self, path: &str) -> Value {
        reqwest::get(self.url(path))
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn post(&self, path: &str, body: &Value) -> (StatusCode, Value) {
        let response = reqwest::Client::new()
            .post(self.url(path))
            .json(body)
            .send()
            .await
            .unwrap();
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    async fn ops(&self, ops: Value) -> (StatusCode, Value) {
        self.post("/api/project/ops", &json!({ "ops": ops })).await
    }

    /// Apply operations that the test expects to succeed.
    async fn apply(&self, ops: Value) -> Value {
        let (status, body) = self.ops(ops).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    async fn revision(&self) -> u64 {
        self.get("/api/status").await["revision"].as_u64().unwrap()
    }

    fn on_disk(&self) -> String {
        std::fs::read_to_string(&self.path).unwrap()
    }

    async fn png(&self, frame: u32) -> Vec<u8> {
        let body = self.get(&format!("/api/frame?frame={frame}")).await;
        BASE64
            .decode(body["png_base64"].as_str().expect("a frame"))
            .unwrap()
    }

    /// A connected socket that has received the initial project.
    async fn socket(&self) -> Ws {
        let (mut ws, _) = connect_async(format!("ws://{}/ws", self.addr))
            .await
            .unwrap();
        recv_until(&mut ws, |v| v["type"] == "project_updated").await;
        ws
    }
}

async fn send(ws: &mut Ws, message: &Value) {
    ws.send(WsMessage::Text(message.to_string().into()))
        .await
        .unwrap();
}

/// Send a message carrying a `request_id` and return the reply to it.
///
/// A `get_project` follows the message, so a server that ignores it fails here instead of
/// keeping the test waiting.
async fn request(ws: &mut Ws, message: Value) -> Value {
    let id = message["request_id"].clone();
    send(ws, &message).await;
    send(ws, &json!({ "type": "get_project", "request_id": "after" })).await;
    let reply = recv_until(ws, |v| v["request_id"] == id || v["request_id"] == "after").await;
    assert_eq!(reply["request_id"], id, "no reply to {message}");
    recv_until(ws, |v| v["request_id"] == "after").await;
    reply
}

/// The status of a refused WebSocket upgrade, or `Ok` for an accepted one.
async fn upgrade(addr: SocketAddr, headers: &[(header::HeaderName, &str)]) -> Result<(), u16> {
    let mut request = format!("ws://{addr}/ws").into_client_request().unwrap();
    for (name, value) in headers {
        request
            .headers_mut()
            .insert(name.clone(), value.parse().unwrap());
    }
    match connect_async(request).await {
        Ok(_) => Ok(()),
        Err(WsError::Http(response)) => Err(response.status().as_u16()),
        Err(other) => panic!("unexpected upgrade failure: {other}"),
    }
}

// ---- who may use the server ----

#[tokio::test]
async fn foreign_host_is_rejected_on_every_route() {
    let studio = Studio::open().await;
    let client = reqwest::Client::new();
    // What a DNS-rebinding page sends: its own name, resolved to 127.0.0.1.
    let host = format!("attacker.example:{}", studio.addr.port());

    for path in ["/", "/api/status", "/api/project", "/api/frame"] {
        let response = client
            .get(studio.url(path))
            .header(header::HOST, &host)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "GET {path}");
    }
    let response = client
        .post(studio.url("/api/project/ops"))
        .header(header::HOST, &host)
        .header(header::ORIGIN, format!("http://{host}"))
        .json(&json!({ "ops": [{ "op": "add_track", "id": "rebound" }] }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(studio.revision().await, 0);
}

#[tokio::test]
async fn foreign_origin_cannot_edit_or_save() {
    let studio = Studio::open().await;
    studio
        .apply(json!([{ "op": "add_track", "id": "unsaved" }]))
        .await;
    let before = studio.on_disk();
    let client = reqwest::Client::new();

    for origin in [
        "https://evil.example",
        "null",
        "http://localhost:1",
        "http://127.0.0.1:1",
    ] {
        // No body and no Content-Type: a browser sends this without a preflight.
        for path in [
            "/api/project/save",
            "/api/project/undo",
            "/api/project/redo",
        ] {
            let response = client
                .post(studio.url(path))
                .header(header::ORIGIN, origin)
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "POST {path} from {origin}"
            );
        }
    }
    assert_eq!(studio.on_disk(), before);
    assert_eq!(studio.revision().await, 1);
}

#[tokio::test]
async fn websocket_upgrade_rejects_foreign_origin_and_host() {
    let studio = Studio::open().await;
    for origin in ["https://evil.example", "null", "http://localhost:1"] {
        assert_eq!(
            upgrade(studio.addr, &[(header::ORIGIN, origin)]).await,
            Err(403),
            "Origin {origin}"
        );
    }
    let host = format!("attacker.example:{}", studio.addr.port());
    let origin = format!("http://{host}");
    assert_eq!(
        upgrade(
            studio.addr,
            &[(header::HOST, &host), (header::ORIGIN, &origin)]
        )
        .await,
        Err(403)
    );
}

#[tokio::test]
async fn same_origin_and_port_forwarded_requests_are_accepted() {
    let studio = Studio::open().await;
    let port = studio.addr.port();
    let hosts = [
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
        // `ssh -L 8000:127.0.0.1:<port>` keeps a loopback name and changes the port.
        "localhost:8000".to_string(),
    ];
    for (index, host) in hosts.iter().enumerate() {
        let origin = format!("http://{host}");
        let response = reqwest::Client::new()
            .post(studio.url("/api/project/ops"))
            .header(header::HOST, host)
            .header(header::ORIGIN, &origin)
            .json(&json!({ "ops": [{ "op": "add_track", "id": index.to_string() }] }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{host}");
        let headers = [
            (header::HOST, host.as_str()),
            (header::ORIGIN, origin.as_str()),
        ];
        assert_eq!(upgrade(studio.addr, &headers).await, Ok(()), "{host}");
    }
}

// ---- limits ----

#[tokio::test]
async fn oversized_dimensions_are_refused() {
    let studio = Studio::open().await;
    // No frame is requested: rendering the first of these aborted the process.
    for (width, height) in [
        (500_000_000, 1_000_000),
        (16_385, 16),
        (16, 16_385),
        (9_000, 9_000),
    ] {
        let (status, body) = studio
            .ops(json!([{ "op": "update_settings", "width": width, "height": height }]))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{width}x{height}");
        assert_eq!(body["code"], "limit_exceeded");
    }
    // 8K stays available.
    studio
        .apply(json!([{ "op": "update_settings", "width": 7680, "height": 4320 }]))
        .await;
}

#[test]
fn an_oversized_project_does_not_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("huge.rust_motion.json");
    let mut project = small_project();
    project.settings.width = 500_000_000;
    project.settings.height = 1_000_000;
    project.save(&path).unwrap();

    let error = EditSession::open(Some(&path)).unwrap_err().to_string();
    assert!(error.contains("500000000x1000000"), "{error}");
}

fn op(value: Value) -> EditOp {
    serde_json::from_value(value).unwrap()
}

#[test]
fn history_is_bounded_by_bytes() {
    let mut session = EditSession::new(small_project(), None).unwrap();
    let blob = "x".repeat(1_500_000);
    for index in 0..40 {
        let props = json!({ "index": index, "blob": blob });
        session
            .apply_batch(vec![op(json!({ "op": "set_props", "props": props }))], None)
            .unwrap();
    }
    let depth = session.snapshot().undo_depth;
    assert!(depth >= 1);
    assert!(
        depth * 1_500_000 <= 32 * 1024 * 1024,
        "{depth} snapshots of 1.5 MB are kept"
    );
}

#[test]
fn project_size_is_bounded() {
    let mut session = EditSession::new(small_project(), None).unwrap();
    let blob = "x".repeat(1_500_000);
    let error = (0..16)
        .find_map(|index| {
            let patch = json!({ "op": "patch_props", "patch": { (format!("k{index}")): blob } });
            session.apply_batch(vec![op(patch)], None).err()
        })
        .expect("the project must stop growing");
    assert_eq!(error.code(), "limit_exceeded");
}

#[tokio::test]
async fn http_and_websocket_share_one_request_size_limit() {
    let studio = Studio::open().await;
    // Valid JSON that would apply a small edit, padded past the limit.
    let padding = " ".repeat(12 << 20);
    let message =
        format!(r#"{{"type":"apply_ops",{padding}"ops":[{{"op":"add_track","id":"padded"}}]}}"#);
    let mut ws = studio.socket().await;
    // The server may close the connection while the message is still being written.
    let _ = ws.send(WsMessage::Text(message.into())).await;
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(Ok(reply)) = ws.next().await {
            if let WsMessage::Text(text) = reply {
                let reply: Value = serde_json::from_str(&text).unwrap();
                assert_ne!(reply["type"], "ack", "the oversized message was applied");
            }
        }
    })
    .await
    .expect("the server closes the connection");
    assert_eq!(studio.revision().await, 0);

    // A request below the limit but above axum's 2 MB default works over HTTP.
    studio
        .apply(json!([{ "op": "set_props", "props": { "blob": "x".repeat(3 << 20) } }]))
        .await;
}

// ---- saving ----

#[tokio::test]
async fn save_refuses_to_overwrite_a_file_changed_on_disk() {
    let studio = Studio::open().await;
    studio
        .apply(json!([{ "op": "add_track", "id": "studio" }]))
        .await;
    let mut theirs = small_project();
    theirs.props = json!({ "title": "edited elsewhere" });
    theirs.save(&studio.path).unwrap();
    let before = studio.on_disk();

    let (status, body) = studio.post("/api/project/save", &json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "file_changed");
    assert_eq!(studio.on_disk(), before);
    assert_eq!(studio.get("/api/status").await["dirty"], true);
    let mut ws = studio.socket().await;
    let reply = request(&mut ws, json!({ "type": "save", "request_id": "s" })).await;
    assert_eq!(reply["code"], "file_changed");

    // Removing the file is a change too.
    std::fs::remove_file(&studio.path).unwrap();
    let (status, _) = studio.post("/api/project/save", &json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(!studio.path.exists());

    // `force` overwrites, and later saves compare with what was written.
    let (status, _) = studio
        .post("/api/project/save", &json!({ "force": true }))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(Project::load(&studio.path).unwrap().tracks[0].id, "studio");
    studio
        .apply(json!([{ "op": "add_track", "id": "more" }]))
        .await;
    for _ in 0..2 {
        let (status, body) = studio.post("/api/project/save", &json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn save_through_a_symlink_updates_its_target() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.rust_motion.json");
    let link = dir.path().join("link.rust_motion.json");
    small_project().save(&target).unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let studio = Studio::serve(dir, link.clone()).await;

    studio
        .apply(json!([{ "op": "set_props", "props": { "title": "new" } }]))
        .await;
    let (status, body) = studio.post("/api/project/save", &json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(Project::load(&target).unwrap().props["title"], "new");
}

// ---- revisions ----

#[tokio::test]
async fn websocket_expected_revision_must_be_an_unsigned_integer() {
    let studio = Studio::open().await;
    let mut ws = studio.socket().await;
    for bad in [json!("0"), json!(-1), json!(0.0)] {
        for kind in ["apply_ops", "undo", "redo", "save"] {
            let mut message = json!({ "type": kind, "request_id": "r", "expected_revision": bad });
            if kind == "apply_ops" {
                message["ops"] = json!([{ "op": "add_track", "id": "unchecked" }]);
            }
            let reply = request(&mut ws, message).await;
            assert_eq!(reply["type"], "error", "{kind} {bad}");
            assert_eq!(reply["code"], "invalid_request", "{kind} {bad}");
        }
    }
    assert_eq!(studio.revision().await, 0);
}

#[tokio::test]
async fn save_checks_expected_revision() {
    let studio = Studio::open().await;
    studio
        .apply(json!([{ "op": "add_track", "id": "a" }]))
        .await;
    let before = studio.on_disk();

    let stale = json!({ "expected_revision": 0 });
    let (status, body) = studio.post("/api/project/save", &stale).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "conflict");
    let mut ws = studio.socket().await;
    let message = json!({ "type": "save", "request_id": "s", "expected_revision": 0 });
    assert_eq!(request(&mut ws, message).await["code"], "conflict");
    assert_eq!(studio.on_disk(), before);

    let (status, _) = studio
        .post("/api/project/save", &json!({ "expected_revision": 1 }))
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn misspelled_expected_revision_is_an_error() {
    let studio = Studio::open().await;
    studio
        .apply(json!([{ "op": "add_track", "id": "a" }]))
        .await;
    let ops = json!([{ "op": "add_track", "id": "b" }]);

    for (path, body) in [
        ("ops", json!({ "expected_revison": 0, "ops": ops })),
        ("undo", json!({ "expected_revison": 0 })),
        ("save", json!({ "expected_revison": 0 })),
    ] {
        let (status, _) = studio.post(&format!("/api/project/{path}"), &body).await;
        assert!(status.is_client_error(), "{path}: {status}");
    }
    let mut ws = studio.socket().await;
    for message in [
        json!({ "type": "apply_ops", "request_id": "a", "expected_revison": 0, "ops": ops }),
        json!({ "type": "undo", "request_id": "u", "expected_revison": 0 }),
    ] {
        assert_eq!(request(&mut ws, message).await["type"], "error");
    }
    assert_eq!(studio.revision().await, 1);
}

#[tokio::test]
async fn undo_body_without_a_json_content_type_is_rejected() {
    let studio = Studio::open().await;
    studio
        .apply(json!([{ "op": "add_track", "id": "a" }]))
        .await;

    // The stale revision in this body must not be skipped over.
    let response = reqwest::Client::new()
        .post(studio.url("/api/project/undo"))
        .body(r#"{"expected_revision":0}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(studio.revision().await, 1);
}

#[tokio::test]
async fn stale_undo_and_redo_conflict() {
    let studio = Studio::open().await;
    studio
        .apply(json!([{ "op": "add_track", "id": "a" }]))
        .await;
    studio
        .apply(json!([{ "op": "add_track", "id": "b" }]))
        .await;

    let revision = |n: u64| json!({ "expected_revision": n });
    let (status, body) = studio.post("/api/project/undo", &revision(1)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "conflict");
    assert_eq!(studio.revision().await, 2);
    let (status, _) = studio.post("/api/project/undo", &revision(2)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = studio.post("/api/project/redo", &revision(2)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "conflict");

    let mut ws = studio.socket().await;
    for kind in ["undo", "redo"] {
        let message = json!({ "type": kind, "request_id": kind, "expected_revision": 1 });
        assert_eq!(
            request(&mut ws, message).await["code"],
            "conflict",
            "{kind}"
        );
    }
    assert_eq!(studio.revision().await, 3);
}

// ---- unknown input ----

#[tokio::test]
async fn unknown_and_empty_edits_are_errors() {
    let studio = Studio::open().await;
    studio
        .apply(json!([
            { "op": "add_track", "id": "main" },
            { "op": "add_clip", "track_id": "main", "clip": {
                "id": "c", "composition": "HelloWorld", "start": 0, "duration": 10 } },
            { "op": "upsert_event", "id": "beat", "frame": 1 }
        ]))
        .await;
    studio
        .apply(json!([{ "op": "add_track", "id": "x" }]))
        .await;
    let (status, _) = studio.post("/api/project/undo", &json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let revision = studio.revision().await;

    for op in [
        json!({ "op": "update_settings", "widht": 999 }),
        json!({ "op": "update_settings", "backend": "gpu" }),
        json!({ "op": "update_settings", "frame_end": 3 }),
        json!({ "op": "update_settings" }),
        json!({ "op": "set_composition", "composition": "HelloWorld", "name": 1 }),
        json!({ "op": "set_props", "props": {}, "merge": true }),
        json!({ "op": "patch_props", "patch": {}, "props": {} }),
        json!({ "op": "add_track", "id": "y", "clips": [] }),
        json!({ "op": "remove_track", "track_id": "main", "id": "main" }),
        json!({ "op": "update_clip", "track_id": "main", "clip_id": "c", "strat": 5 }),
        json!({ "op": "update_clip", "track_id": "main", "clip_id": "c" }),
        json!({ "op": "move_clip", "from_track_id": "main", "to_track_id": "main",
                "clip_id": "c", "start": 1, "duration": 2 }),
        json!({ "op": "remove_clip", "track_id": "main", "clip_id": "c", "force": true }),
        json!({ "op": "upsert_event", "id": "beat", "frame": 2, "name": "b" }),
        json!({ "op": "remove_event", "id": "beat", "frame": 1 }),
    ] {
        let (status, _) = studio.ops(json!([op])).await;
        assert!(status.is_client_error(), "{op}: {status}");
    }
    let envelope = json!({ "ops": [{ "op": "add_track", "id": "y" }], "dry_run": true });
    let (status, _) = studio.post("/api/project/ops", &envelope).await;
    assert!(status.is_client_error(), "unknown request field: {status}");
    let response = reqwest::get(studio.url("/api/frame?frame=0&widht=10"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let status = studio.get("/api/status").await;
    assert_eq!(status["revision"], revision);
    // A rejected edit leaves the redo history alone.
    assert_eq!(status["can_redo"], true);
}

#[tokio::test]
async fn null_clears_crf_and_preset() {
    let studio = Studio::open().await;
    studio
        .apply(json!([{ "op": "update_settings", "crf": 20, "preset": "slow" }]))
        .await;
    // An absent field keeps its value.
    let kept = studio
        .apply(json!([{ "op": "update_settings", "width": 200 }]))
        .await;
    assert_eq!(kept["project"]["settings"]["crf"], 20);
    let cleared = studio
        .apply(json!([{ "op": "update_settings", "crf": null, "preset": null }]))
        .await;
    assert_eq!(cleared["project"]["settings"]["crf"], Value::Null);
    assert_eq!(cleared["project"]["settings"]["preset"], Value::Null);
}

#[tokio::test]
async fn unknown_websocket_messages_get_an_error_reply() {
    let studio = Studio::open().await;
    let mut ws = studio.socket().await;
    for message in [
        json!({ "type": "applyops", "request_id": "type" }),
        json!({ "type": 5, "request_id": "number" }),
        json!({ "type": "get_project", "request_id": "field", "verbose": true }),
        json!({ "type": "seek", "frame": 1, "composition": "HelloWorld", "request_id": "seek" }),
        json!({ "seek": 1, "compositon": "HelloWorld", "request_id": "legacy" }),
        json!({ "request_id": "empty" }),
    ] {
        let reply = request(&mut ws, message.clone()).await;
        assert_eq!(reply["type"], "error", "{message}");
        assert_eq!(reply["code"], "invalid_request", "{message}");
    }

    // The untyped messages of earlier releases still work.
    send(
        &mut ws,
        &json!({ "seek": 7, "composition": "CyberpunkGrid" }),
    )
    .await;
    let frame = recv_until(&mut ws, |v| v["type"] == "frame" && v["frame"] == 7).await;
    assert_eq!(frame["composition"], "CyberpunkGrid");
    send(&mut ws, &json!({ "composition": null })).await;
    recv_until(&mut ws, |v| {
        v["type"] == "frame" && v["composition"] == "HelloWorld" && v["frame"] == 7
    })
    .await;
}

#[tokio::test]
async fn requests_and_operations_must_be_json_objects() {
    let studio = Studio::open().await;
    // serde also reads a struct from an array, which would make field order part of the protocol.
    for (path, body) in [
        ("ops", json!([[{ "op": "add_track", "id": "a" }], null])),
        ("undo", json!([null])),
        ("save", json!([null, true])),
    ] {
        let (status, _) = studio.post(&format!("/api/project/{path}"), &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }
    let (status, body) = studio.ops(json!([["add_track", "a"]])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_op");

    let mut ws = studio.socket().await;
    send(&mut ws, &json!([7])).await;
    send(
        &mut ws,
        &json!({ "type": "get_project", "request_id": "after" }),
    )
    .await;
    let reply = recv_until(&mut ws, |v| {
        v["type"] == "error" || v["request_id"] == "after"
    })
    .await;
    assert_eq!(reply["code"], "invalid_request", "{reply}");
    assert_eq!(studio.revision().await, 0);
}

// ---- preview and command line ----

#[tokio::test]
async fn preview_pixels_follow_edits() {
    let studio = Studio::open().await;
    let original = studio.png(0).await;

    studio
        .apply(json!([{ "op": "set_props", "props": { "title": "Changed" } }]))
        .await;
    assert_ne!(studio.png(0).await, original, "props");
    let (status, _) = studio.post("/api/project/undo", &json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(studio.png(0).await, original, "undo");

    studio
        .apply(json!([
            { "op": "add_track", "id": "main" },
            { "op": "add_clip", "track_id": "main", "clip": {
                "id": "c", "composition": "HelloWorld", "start": 0, "duration": 30,
                "props": { "title": "Clip" } } }
        ]))
        .await;
    let clip = studio.png(0).await;
    assert_ne!(clip, original, "timeline");
    studio
        .apply(
            json!([{ "op": "update_clip", "track_id": "main", "clip_id": "c",
                        "props_patch": { "title": "Patched" } }]),
        )
        .await;
    assert_ne!(studio.png(0).await, clip, "clip props");

    studio
        .apply(json!([{ "op": "update_settings", "width": 200, "height": 120 }]))
        .await;
    let image = image::load_from_memory(&studio.png(0).await).unwrap();
    assert_eq!((image.width(), image.height()), (200, 120));
}

#[test]
fn studio_project_help_names_only_project_files() {
    let command = Cli::command();
    let help = command
        .find_subcommand("studio")
        .unwrap()
        .get_arguments()
        .find(|argument| argument.get_id() == "project")
        .unwrap()
        .get_help()
        .unwrap()
        .to_string();
    assert!(help.contains(".rust_motion.json"), "{help}");
    assert!(!help.contains("or script"), "{help}");
}
