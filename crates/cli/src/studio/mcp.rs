//! `rust-motion mcp`: an agent edits the project over MCP on stdio while the studio server shows
//! the same session to a browser, so every edit of the agent is published like any other.

use std::io::{self, Cursor};
use std::net::{Ipv4Addr, SocketAddr};
use std::ops::RangeInclusive;
use std::path::Path;

use anyhow::Context;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use rust_motion_mcp::{text_content, tools::ToolDef, McpServer, ToolProvider};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use tokio::{net::TcpListener, runtime::Handle, sync::oneshot};

use super::session::{EditSession, SessionError, SessionSnapshot};
use super::{
    from_object, open_browser, parse_ops, project_json, studio_router, ApplyOpsRequest,
    RevisionRequest, SaveRequest, StudioState,
};

/// The longest side of a preview picture when the call does not say.
const DEFAULT_MAX_SIDE: u32 = 1280;
const MAX_SIDE: RangeInclusive<u32> = 64..=4096;

const INSTRUCTIONS: &str = "Live editing of one Rust Motion project file, which a person can \
watch in a browser. Start with project_get: it gives the project, its revision and the preview \
URL; tell the person that URL. Change the project with project_edit, look at the result with \
preview_frame and take back what is wrong with project_undo. Nothing is written to disk until \
project_save.";

/// Edit the project file at `project` over MCP on stdin and stdout, and show it on a studio
/// server at `127.0.0.1:port`, until stdin closes. Port 0 lets the system pick one.
///
/// Only JSON-RPC is written to stdout; the address of the preview goes to stderr.
///
/// # Errors
///
/// The project does not load, the port cannot be listened on, or stdin or stdout fails.
pub async fn run_mcp(port: u16, open: bool, project: &Path) -> anyhow::Result<()> {
    let session = EditSession::open(Some(project))?;
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
        .await
        .with_context(|| format!("cannot listen on 127.0.0.1:{port}"))?;
    let port = listener.local_addr()?.port();
    let url = format!("http://127.0.0.1:{port}");
    let state = StudioState::new(port, session);
    let app = studio_router(state.clone(), None);
    eprintln!("rust-motion mcp: preview of {} at {url}", project.display());
    if open {
        open_browser(&url);
    }

    let tools = LiveTools {
        state,
        url,
        runtime: Handle::current(),
    };
    // A thread of its own and not a blocking task: the runtime waits for those when it shuts
    // down, and this one reads stdin for as long as the client keeps it open.
    let (finished, client_left) = oneshot::channel();
    std::thread::Builder::new()
        .name("mcp-stdio".into())
        .spawn(move || {
            // Stdout is not locked for the whole loop, so that a print elsewhere cannot hang a
            // render that the loop is waiting for.
            let result =
                McpServer::with_provider(tools).run_stdio(io::stdin().lock(), io::stdout());
            let _ = finished.send(result);
        })?;
    tokio::select! {
        result = client_left => result.context("the MCP server stopped unexpectedly")??,
        result = async { axum::serve(listener, app).await } => result?,
    }
    Ok(())
}

/// The tools of `rust-motion mcp`, on the session the studio server shows.
struct LiveTools {
    state: StudioState,
    url: String,
    runtime: Handle,
}

impl ToolProvider for LiveTools {
    fn server_name(&self) -> &str {
        "Rust Motion live editor"
    }

    fn instructions(&self) -> &str {
        INSTRUCTIONS
    }

    fn tools(&self) -> Vec<ToolDef> {
        tool_definitions()
    }

    fn call_tool(&self, name: &str, arguments: Value) -> Result<Value, String> {
        match name {
            "project_get" => {
                let NoArguments {} = parse(arguments)?;
                Ok(self.project())
            }
            "project_edit" => {
                let request: ApplyOpsRequest = parse(arguments)?;
                edited(parse_ops(request.ops).and_then(|ops| {
                    self.state
                        .edit(|session| session.apply_batch(ops, request.expected_revision))
                }))
            }
            "project_undo" => {
                let request: RevisionRequest = parse(arguments)?;
                edited(
                    self.state
                        .edit(|session| session.undo(request.expected_revision)),
                )
            }
            "project_redo" => {
                let request: RevisionRequest = parse(arguments)?;
                edited(
                    self.state
                        .edit(|session| session.redo(request.expected_revision)),
                )
            }
            "project_save" => {
                let request: SaveRequest = parse(arguments)?;
                let (path, revision) = self
                    .state
                    .save(request.expected_revision, request.force)
                    .map_err(session_error)?;
                Ok(json!({
                    "path": path.display().to_string(),
                    "revision": revision,
                    "dirty": false,
                }))
            }
            "preview_frame" => self.preview(parse(arguments)?),
            _ => Err(format!("unknown tool '{name}'")),
        }
    }

    fn content(&self, _name: &str, mut result: Value) -> Vec<Value> {
        let png = result
            .as_object_mut()
            .and_then(|result| result.remove("png_base64"));
        let mut content = vec![text_content(&result)];
        if let Some(data) = png {
            content.push(json!({ "type": "image", "data": data, "mimeType": "image/png" }));
        }
        content
    }
}

impl LiveTools {
    fn project(&self) -> Value {
        let mut project = project_json(&self.state.snapshot());
        project["preview_url"] = self.url.as_str().into();
        project["compositions"] = crate::built_in_registry().ids().into();
        project
    }

    /// The frame as the studio's preview draws it, scaled down to `max_side`.
    fn preview(&self, request: PreviewRequest) -> Result<Value, String> {
        let frame = request.frame.unwrap_or(0);
        let max_side = request.max_side.unwrap_or(DEFAULT_MAX_SIDE);
        if !MAX_SIDE.contains(&max_side) {
            return Err(invalid_request(format!(
                "max_side {max_side} is outside {}..={}",
                MAX_SIDE.start(),
                MAX_SIDE.end()
            )));
        }
        let duration = self.state.lock().project().settings.duration;
        if frame >= duration {
            return Err(invalid_request(format!(
                "frame {frame} is outside 0..={}",
                duration.saturating_sub(1)
            )));
        }
        let failed = |err: anyhow::Error| format!("[render_failed] {err:#}");
        let (revision, _, png, _) = self
            .runtime
            .block_on(self.state.render_cached_frame(frame, None))
            .map_err(failed)?;
        let (png, width, height) = fit(&png, max_side).map_err(failed)?;
        Ok(json!({
            "frame": frame,
            "revision": revision,
            "width": width,
            "height": height,
            "png_base64": BASE64.encode(png),
        }))
    }
}

/// A PNG and its size, scaled down if a side is longer than `max_side`.
fn fit(png: &[u8], max_side: u32) -> anyhow::Result<(Vec<u8>, u32, u32)> {
    let format = image::ImageFormat::Png;
    let (width, height) =
        image::ImageReader::with_format(Cursor::new(png), format).into_dimensions()?;
    let longest = width.max(height);
    if longest <= max_side {
        return Ok((png.to_vec(), width, height));
    }
    let scaled = |side: u32| {
        let side =
            (u64::from(side) * u64::from(max_side) + u64::from(longest) / 2) / u64::from(longest);
        u32::try_from(side).map_or(max_side, |side| side.max(1))
    };
    let (width_out, height_out) = (scaled(width), scaled(height));
    let mut pixels = image::load_from_memory_with_format(png, format)?.into_rgba8();
    // Resampling straight alpha would bleed the colour of transparent pixels into the others.
    for pixel in pixels.pixels_mut() {
        let [red, green, blue, alpha] = pixel.0;
        let premultiplied =
            |channel: u8| ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8;
        pixel.0 = [
            premultiplied(red),
            premultiplied(green),
            premultiplied(blue),
            alpha,
        ];
    }
    let resized = image::imageops::resize(
        &pixels,
        width_out,
        height_out,
        image::imageops::FilterType::Triangle,
    );
    Ok((crate::serve::preview_png(resized)?, width_out, height_out))
}

/// The state after an edit, without the project, which can be large.
fn edited(result: Result<std::sync::Arc<SessionSnapshot>, SessionError>) -> Result<Value, String> {
    let snapshot = result.map_err(session_error)?;
    Ok(json!({
        "revision": snapshot.revision,
        "dirty": snapshot.dirty,
        "can_undo": snapshot.can_undo,
        "can_redo": snapshot.can_redo,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArguments {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewRequest {
    #[serde(default)]
    frame: Option<u32>,
    #[serde(default)]
    max_side: Option<u32>,
}

/// The arguments of a call, as strictly as the HTTP API reads a request body.
fn parse<T: DeserializeOwned>(arguments: Value) -> Result<T, String> {
    let arguments = if arguments.is_null() {
        json!({})
    } else {
        arguments
    };
    from_object(arguments).map_err(|err| invalid_request(err.to_string()))
}

fn invalid_request(message: String) -> String {
    format!("[invalid_request] {message}")
}

fn session_error(err: SessionError) -> String {
    format!("[{}] {err}", err.code())
}

const EDIT_DESCRIPTION: &str = "Edit the project with a batch of operations applied atomically: \
all of them apply or the project does not change. Browsers showing the preview get the result at \
once; the file is written only by project_save. Each operation is an object with an `op` field:
- set_composition {composition}: the built-in composition drawn when there are no tracks
- set_props {props}: replace the project's props
- patch_props {patch}: merge into the props (JSON Merge Patch; null removes a key)
- update_settings {width?, height?, fps?, duration?, scale?, crf?, preset?, frame_step?}: at \
least one; duration is in frames; null clears crf or preset
- add_track {id}
- remove_track {track_id}
- add_clip {track_id, clip: {id, composition, start, duration, props}}: start and duration are in \
frames
- update_clip {track_id, clip_id, composition?, start?, duration?, props?, props_patch?}: at \
least one change
- move_clip {from_track_id, to_track_id, clip_id, start}
- remove_clip {track_id, clip_id}
- upsert_event {id, frame}: add or move a named time event
- remove_event {id}
- replace_project {project}: a whole project, as project_get returns it
Once the project has tracks, even empty ones, frames are drawn from the clips and their props, \
not from the project's composition and props. Pass expected_revision to fail with [conflict] \
instead of editing over a change made in the browser. The result is the new revision, without the \
project. Example: {\"ops\": [{\"op\": \"patch_props\", \"patch\": {\"title\": \"Hello\"}}]}";

fn tool_definitions() -> Vec<ToolDef> {
    let revision = json!({
        "type": "integer",
        "minimum": 0,
        "description": "Fail with [conflict] unless the project is at this revision",
    });
    let only_revision = json!({
        "type": "object",
        "properties": { "expected_revision": revision },
        "additionalProperties": false,
    });
    vec![
        ToolDef {
            name: "project_get",
            description: "Read the project being edited: its revision, whether it has unsaved \
                          changes (dirty), the file path, the preview URL for the person \
                          watching, the IDs of the built-in compositions and the whole project.",
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false,
            }),
        },
        ToolDef {
            name: "project_edit",
            description: EDIT_DESCRIPTION,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "ops": {
                        "type": "array",
                        "minItems": 1,
                        "description": "Operations, applied in order",
                        "items": { "anyOf": operation_schemas() },
                    },
                    "expected_revision": revision,
                },
                "required": ["ops"],
                "additionalProperties": false,
            }),
        },
        ToolDef {
            name: "project_undo",
            description: "Undo the last edit, made over MCP or in the browser.",
            input_schema: only_revision.clone(),
        },
        ToolDef {
            name: "project_redo",
            description: "Redo the edit that project_undo took back.",
            input_schema: only_revision,
        },
        ToolDef {
            name: "project_save",
            description: "Write the project to the file given at launch; no other file can be \
                          written. Fails with [file_changed] if that file was changed on disk \
                          since it was read or saved.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "expected_revision": revision,
                    "force": {
                        "type": "boolean",
                        "default": false,
                        "description": "Overwrite a file that changed on disk. This discards the \
                                        changes made on disk: ask the person first.",
                    },
                },
                "additionalProperties": false,
            }),
        },
        ToolDef {
            name: "preview_frame",
            description: "Look at a frame of the project as it now is: a PNG from the CPU \
                          reference renderer, the picture the browser preview shows. Only \
                          built-in compositions are drawn and asset files are not read.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "frame": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 0,
                        "description": "Frame number, below the project's duration",
                    },
                    "max_side": {
                        "type": "integer",
                        "minimum": MAX_SIDE.start(),
                        "maximum": MAX_SIDE.end(),
                        "default": DEFAULT_MAX_SIDE,
                        "description": "A picture with a longer side is scaled down to this",
                    },
                },
                "additionalProperties": false,
            }),
        },
    ]
}

/// One JSON Schema for each [`EditOp`](super::session::EditOp).
fn operation_schemas() -> Vec<Value> {
    let text = json!({ "type": "string" });
    let object = json!({ "type": "object" });
    let count = json!({ "type": "integer", "minimum": 0 });
    let number = json!({ "type": "number" });
    let clip = json!({
        "type": "object",
        "properties": {
            "id": text,
            "composition": text,
            "start": count,
            "duration": count,
            "props": object,
        },
        "required": ["id", "composition", "start", "duration"],
        "additionalProperties": false,
    });
    let operation = |name: &str, mut properties: Value, required: &[&str]| {
        properties["op"] = json!({ "const": name });
        let required: Vec<&str> = ["op"].iter().chain(required).copied().collect();
        json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        })
    };
    vec![
        operation(
            "set_composition",
            json!({ "composition": text }),
            &["composition"],
        ),
        operation("set_props", json!({ "props": object }), &["props"]),
        operation("patch_props", json!({ "patch": object }), &["patch"]),
        operation(
            "update_settings",
            json!({
                "width": count,
                "height": count,
                "fps": number,
                "duration": count,
                "scale": number,
                "crf": { "type": ["integer", "null"], "minimum": 0 },
                "preset": { "type": ["string", "null"] },
                "frame_step": count,
            }),
            &[],
        ),
        operation("add_track", json!({ "id": text }), &["id"]),
        operation("remove_track", json!({ "track_id": text }), &["track_id"]),
        operation(
            "add_clip",
            json!({ "track_id": text, "clip": clip }),
            &["track_id", "clip"],
        ),
        operation(
            "update_clip",
            json!({
                "track_id": text,
                "clip_id": text,
                "composition": text,
                "start": count,
                "duration": count,
                "props": object,
                "props_patch": object,
            }),
            &["track_id", "clip_id"],
        ),
        operation(
            "move_clip",
            json!({
                "from_track_id": text,
                "to_track_id": text,
                "clip_id": text,
                "start": count,
            }),
            &["from_track_id", "to_track_id", "clip_id", "start"],
        ),
        operation(
            "remove_clip",
            json!({ "track_id": text, "clip_id": text }),
            &["track_id", "clip_id"],
        ),
        operation(
            "upsert_event",
            json!({ "id": text, "frame": count }),
            &["id", "frame"],
        ),
        operation("remove_event", json!({ "id": text }), &["id"]),
        operation(
            "replace_project",
            json!({ "project": object }),
            &["project"],
        ),
    ]
}
