//! The `/ws` protocol: client messages, project updates and latest-wins preview frames.

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    response::IntoResponse,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use tokio::{sync::broadcast::error::RecvError, task::JoinHandle};

use super::session::SessionError;
use super::{from_object, parse_ops, snapshot_json, RenderedFrame, StudioState, MAX_REQUEST_BYTES};

/// A message with a `type`. `request_id` is taken off before this is parsed.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ClientMessage {
    GetProject {},
    ApplyOps {
        ops: Vec<Value>,
        #[serde(default)]
        expected_revision: Option<u64>,
    },
    Undo {
        #[serde(default)]
        expected_revision: Option<u64>,
    },
    Redo {
        #[serde(default)]
        expected_revision: Option<u64>,
    },
    Save {
        #[serde(default)]
        expected_revision: Option<u64>,
        #[serde(default)]
        force: bool,
    },
    Seek {
        #[serde(alias = "seek")]
        frame: u32,
    },
}

/// The message without a `type` that earlier releases understood:
/// `{ "seek": 42, "composition": "HelloWorld" }`, where either field may be left out.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UntypedSeek {
    #[serde(default)]
    seek: Option<u32>,
    /// `Some(None)`, which is `null` in JSON, returns to the project's own composition.
    #[serde(default, deserialize_with = "present")]
    composition: Option<Option<String>>,
}

fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

/// What one client is looking at.
#[derive(Debug, Clone, Default)]
struct View {
    frame: u32,
    composition_override: Option<String>,
}

/// A frame being rendered for one client, abandoned when the connection ends.
struct Render {
    frame: u32,
    task: JoinHandle<anyhow::Result<RenderedFrame>>,
}

impl Render {
    fn start(state: &StudioState, view: View) -> Self {
        let state = state.clone();
        let frame = view.frame;
        let task = tokio::spawn(async move {
            state
                .render_cached_frame(view.frame, view.composition_override)
                .await
        });
        Self { frame, task }
    }

    /// The message carrying the result of the render in `slot`. Never resolves without one.
    async fn finished(slot: &mut Option<Self>) -> Value {
        let Some(render) = slot else {
            return std::future::pending().await;
        };
        let result = (&mut render.task).await;
        let frame = render.frame;
        *slot = None;
        match result
            .map_err(anyhow::Error::from)
            .and_then(|result| result)
        {
            Ok((revision, composition, png, cached)) => json!({
                "type": "frame",
                "frame": frame,
                "revision": revision,
                "composition": composition,
                "cached": cached,
                "data": BASE64.encode(png.as_ref()),
            }),
            Err(err) => json!({
                "type": "error",
                "code": "render_failed",
                "frame": frame,
                "message": err.to_string(),
            }),
        }
    }
}

impl Drop for Render {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<StudioState>,
) -> impl IntoResponse {
    ws.max_message_size(MAX_REQUEST_BYTES)
        .max_frame_size(MAX_REQUEST_BYTES)
        .on_upgrade(move |socket| handle_socket(socket, state))
}

async fn send_json(socket: &mut WebSocket, value: Value) -> bool {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .is_ok()
}

/// Serve one connection.
///
/// A finished frame is always sent. Seeks and edits that arrive during a render only mark the
/// view as stale, so the next render shows the newest state and a stream of input cannot keep
/// frames from being delivered.
async fn handle_socket(mut socket: WebSocket, state: StudioState) {
    let (initial, mut updates) = state.subscribe();
    let mut view = View::default();
    let mut stale = true;
    let mut render = None;
    if !send_json(&mut socket, snapshot_json(&initial)).await {
        return;
    }

    loop {
        if stale && render.is_none() {
            stale = false;
            render = Some(Render::start(&state, view.clone()));
        }
        let reply = tokio::select! {
            frame = Render::finished(&mut render) => Some(frame),
            update = updates.recv() => match update {
                Ok(snapshot) => {
                    stale = true;
                    Some(snapshot_json(&snapshot))
                }
                // The newest updates are still queued.
                Err(RecvError::Lagged(_)) => None,
                Err(RecvError::Closed) => return,
            },
            message = socket.recv() => match message {
                Some(Ok(Message::Text(text))) => {
                    handle_message(&text, &state, &mut view, &mut stale)
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => None,
            },
        };
        if let Some(reply) = reply {
            if !send_json(&mut socket, reply).await {
                return;
            }
        }
    }
}

enum Failure {
    /// The message itself is not one of the protocol's.
    Request(String),
    Session(SessionError),
}

impl From<SessionError> for Failure {
    fn from(error: SessionError) -> Self {
        Self::Session(error)
    }
}

impl From<serde_json::Error> for Failure {
    fn from(error: serde_json::Error) -> Self {
        Self::Request(error.to_string())
    }
}

/// Act on one text message and return the reply to it, if it has one.
fn handle_message(
    text: &str,
    state: &StudioState,
    view: &mut View,
    stale: &mut bool,
) -> Option<Value> {
    let mut message: Value = match serde_json::from_str(text) {
        Ok(message) => message,
        Err(err) => {
            return Some(json!({
                "type": "error",
                "code": "invalid_json",
                "message": err.to_string(),
            }));
        }
    };
    let request_id = message
        .as_object_mut()
        .and_then(|message| message.remove("request_id"));
    let mut reply = match respond(message, state, view, stale) {
        Ok(reply) => reply?,
        Err(Failure::Request(message)) => {
            json!({ "type": "error", "code": "invalid_request", "message": message })
        }
        Err(Failure::Session(err)) => {
            json!({ "type": "error", "code": err.code(), "message": err.to_string() })
        }
    };
    if let (Some(reply), Some(id)) = (reply.as_object_mut(), request_id) {
        reply.insert("request_id".into(), id);
    }
    Some(reply)
}

/// Edits are not rendered from here: publishing them reaches this connection like any other.
fn respond(
    message: Value,
    state: &StudioState,
    view: &mut View,
    stale: &mut bool,
) -> Result<Option<Value>, Failure> {
    let ack = |revision: u64| json!({ "type": "ack", "revision": revision });
    if message.get("type").is_none() {
        let UntypedSeek { seek, composition } = from_object(message)?;
        if seek.is_none() && composition.is_none() {
            return Err(Failure::Request(
                "expected a 'type', 'seek' or 'composition'".into(),
            ));
        }
        view.frame = seek.unwrap_or(view.frame);
        if let Some(composition) = composition {
            view.composition_override = composition;
        }
        *stale = true;
        return Ok(None);
    }

    Ok(Some(match from_object(message)? {
        ClientMessage::GetProject {} => snapshot_json(&state.snapshot()),
        ClientMessage::ApplyOps {
            ops,
            expected_revision,
        } => {
            let ops = parse_ops(ops)?;
            let snapshot = state.edit(|session| session.apply_batch(ops, expected_revision))?;
            ack(snapshot.revision)
        }
        ClientMessage::Undo { expected_revision } => ack(state
            .edit(|session| session.undo(expected_revision))?
            .revision),
        ClientMessage::Redo { expected_revision } => ack(state
            .edit(|session| session.redo(expected_revision))?
            .revision),
        ClientMessage::Save {
            expected_revision,
            force,
        } => {
            let (path, revision) = state.save(expected_revision, force)?;
            json!({ "type": "saved", "path": path.display().to_string(), "revision": revision })
        }
        ClientMessage::Seek { frame } => {
            view.frame = frame;
            *stale = true;
            return Ok(None);
        }
    }))
}
