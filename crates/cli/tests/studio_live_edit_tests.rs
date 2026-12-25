//! Integration tests for `rust-motion studio` live project editing REST and WebSocket APIs.

use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rust_motion_cli::studio::{
    session::{default_project, EditSession},
    studio_router, StudioState,
};
use rust_motion_project::Project;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio_tungstenite::{connect_async, tungstenite::Message as WsMessage};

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
