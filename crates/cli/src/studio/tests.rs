//! White-box tests: they control when a render finishes and observe how updates are published,
//! so that nothing depends on timing.

use std::net::SocketAddr;
use std::sync::mpsc;
use std::time::Duration;

use futures_util::{SinkExt, Stream, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio_tungstenite::{connect_async, tungstenite};
use tungstenite::Message as WsMessage;

use super::session::default_project;
use super::*;

/// The test's end of a renderer whose renders finish only when released.
struct Gate {
    /// The frame numbers of the renders that have begun.
    started: UnboundedReceiver<u32>,
    /// One message releases one render. Dropping the sender releases all of them.
    release: mpsc::Sender<()>,
}

fn gated_state() -> (StudioState, Gate) {
    let session = EditSession::new(default_project(), None).unwrap();
    let mut state = StudioState::new(0, session);
    let (started_tx, started) = unbounded_channel();
    let (release, released) = mpsc::channel::<()>();
    let released = Mutex::new(released);
    state.renderer = Arc::new(move |_, _, frame| {
        let _ = started_tx.send(frame);
        let _ = released.lock().unwrap().recv();
        Ok(vec![0])
    });
    (state, Gate { started, release })
}

async fn serve(state: StudioState) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, studio_router(state, None)).await });
    addr
}

/// Read messages until one matches. The timeout only stops a broken server from hanging the test.
async fn recv_until<S>(ws: &mut S, mut matches: impl FnMut(&Value) -> bool) -> Value
where
    S: Stream<Item = Result<WsMessage, tungstenite::Error>> + Unpin,
{
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let message = ws.next().await.expect("socket open").expect("socket read");
            if let WsMessage::Text(text) = message {
                let value: Value = serde_json::from_str(&text).expect("JSON message");
                if matches(&value) {
                    return value;
                }
            }
        }
    })
    .await
    .expect("no matching message")
}

fn text(value: Value) -> WsMessage {
    WsMessage::Text(value.to_string().into())
}

#[tokio::test]
async fn an_aborted_frame_request_keeps_its_render_slot() {
    let (state, mut gate) = gated_state();
    let slots = state.render_slots.available_permits();
    let requests: Vec<_> = (0..slots as u32)
        .map(|frame| {
            let state = state.clone();
            tokio::spawn(async move { state.render_cached_frame(frame, None).await.map(drop) })
        })
        .collect();
    for _ in 0..slots {
        gate.started.recv().await.expect("render started");
    }

    for request in requests {
        request.abort();
        let _ = request.await;
    }
    assert_eq!(
        state.render_slots.available_permits(),
        0,
        "the renders are still running, so none of their slots is free"
    );

    drop(gate.release);
    let _all = state
        .render_slots
        .acquire_many(slots as u32)
        .await
        .expect("slots return when the renders end");
    let (_, _, _, cached) = state.render_cached_frame(0, None).await.unwrap();
    assert!(cached, "a render that outlives its request is still cached");
}

#[tokio::test]
async fn a_finished_render_is_sent_before_the_latest_seek_is_rendered() {
    let (state, mut gate) = gated_state();
    let addr = serve(state).await;
    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();

    // The render for frame 0 is now held. Seek twice while it is.
    assert_eq!(gate.started.recv().await, Some(0));
    for frame in [5, 9] {
        ws.send(text(json!({ "type": "seek", "frame": frame })))
            .await
            .unwrap();
    }
    // The reply shows that the server has read both seeks.
    ws.send(text(json!({ "type": "get_project", "request_id": "read" })))
        .await
        .unwrap();
    recv_until(&mut ws, |v| v["request_id"] == "read").await;

    gate.release.send(()).unwrap();
    gate.release.send(()).unwrap();
    let first = recv_until(&mut ws, |v| v["type"] == "frame").await;
    assert_eq!(first["frame"], 0, "the finished render must not be dropped");
    let second = recv_until(&mut ws, |v| v["type"] == "frame").await;
    assert_eq!(second["frame"], 9, "only the latest seek is rendered next");
    assert_eq!(gate.started.recv().await, Some(9));
}

#[tokio::test]
async fn updates_are_published_while_the_session_is_locked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.rust_motion.json");
    let session = EditSession::new(default_project(), Some(path)).unwrap();
    let mut state = StudioState::new(0, session);
    state.renderer = Arc::new(|_, _, _| Ok(vec![0]));
    let locked = Arc::new(Mutex::new(Vec::new()));
    let (session, seen) = (Arc::clone(&state.session), Arc::clone(&locked));
    // The test runtime has one thread, so only the publisher can hold the lock here.
    state.publish_probe = Some(Arc::new(move || {
        seen.lock().unwrap().push(session.try_lock().is_err());
    }));
    let addr = serve(state).await;

    let client = reqwest::Client::new();
    let base = format!("http://{addr}/api/project");
    let add = json!({ "ops": [{ "op": "add_track", "id": "rest" }] });
    let response = client.post(format!("{base}/ops")).json(&add).send().await;
    assert!(response.unwrap().status().is_success());
    for action in ["undo", "redo", "save"] {
        let response = client.post(format!("{base}/{action}")).send().await;
        assert!(response.unwrap().status().is_success(), "{action}");
    }

    let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    for request in [
        json!({ "type": "apply_ops", "ops": [{ "op": "add_track", "id": "ws" }] }),
        json!({ "type": "undo" }),
        json!({ "type": "redo" }),
        json!({ "type": "save" }),
    ] {
        ws.send(text(request)).await.unwrap();
        recv_until(&mut ws, |v| v["type"] == "ack" || v["type"] == "saved").await;
    }

    // An update published after the lock is released can overtake a newer one.
    assert_eq!(*locked.lock().unwrap(), vec![true; 8]);
}
