//! `rust-motion mcp`: an agent edits the project over MCP on stdio while the studio server shows
//! the same session to a browser, so every edit of the agent is published like any other.

use std::fs::OpenOptions;
use std::io::{self, Cursor, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Context;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use rust_motion_composition::{built_in_props, PropKind};
use rust_motion_mcp::{text_content, tools::ToolDef, McpServer, ToolProvider};
use rust_motion_project::Project;
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use tokio::{net::TcpListener, runtime::Handle, sync::oneshot};

use super::session::{EditOp, EditSession, SessionError, SessionSnapshot};
use super::{
    from_object, open_browser, parse_ops, project_json, studio_router, ApplyOpsRequest,
    RevisionRequest, SaveRequest, StudioState,
};

/// The longest side of a preview picture when the call does not say.
const DEFAULT_MAX_SIDE: u32 = 1280;
const MAX_SIDE: RangeInclusive<u32> = 64..=4096;

const INSTRUCTIONS: &str = "Live editing of one Rust Motion project file, which a person can \
watch and edit in a browser. Start with project_get: it gives the project, its revision, the \
preview URL and the props each composition takes; tell the person the URL. Change the project \
with project_edit, look at the result with preview_frame and take back what is wrong with \
project_undo. After a change of the person's that you have not read, project_undo, project_redo \
and operations that replace a whole value fail with [conflict] until you call project_get again. \
Pass expected_revision to make any change fail if the project has moved. Nothing is written to \
the project file until project_save; edits still unsaved when the session ends go to a new file \
beside it.";

/// Edit the project file at `project` over MCP on stdin and stdout, and show it on a studio
/// server at `127.0.0.1:port`, until stdin closes or the process is interrupted or told to
/// terminate. Port 0 lets the system pick one.
///
/// Only JSON-RPC is written to stdout; the address of the preview goes to stderr. Edits that
/// are unsaved at the end are written to a new file beside the project, named on stderr.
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
        state: state.clone(),
        url,
        runtime: Handle::current(),
        seen: AtomicU64::new(0),
    };
    // Listened for before anything can be edited.
    let interrupted = interrupted()?;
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
    let ended = tokio::select! {
        result = client_left => result
            .context("the MCP server stopped unexpectedly")
            .and_then(|result| result.map_err(Into::into)),
        result = async { axum::serve(listener, app).await } => result.map_err(Into::into),
        () = interrupted => Ok(()),
    };
    if let Some(kept) = keep_unsaved(&state, project)? {
        eprintln!(
            "rust-motion mcp: unsaved edits were written to {}",
            kept.display()
        );
    }
    ended
}

/// Resolves when the process is asked to end, so that it can end with the edits kept.
#[cfg(unix)]
fn interrupted() -> io::Result<impl std::future::Future<Output = ()>> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
}

/// Resolves when the process is asked to end, so that it can end with the edits kept.
#[cfg(not(unix))]
fn interrupted() -> io::Result<impl std::future::Future<Output = ()>> {
    Ok(async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    })
}

/// Write the edits that the project file does not hold to a new file beside it, so that ending
/// the session loses nothing. No file is overwritten. Returns the file, if one was needed.
fn keep_unsaved(state: &StudioState, project: &Path) -> anyhow::Result<Option<PathBuf>> {
    let edited = {
        let session = state.lock();
        if !session.dirty() {
            return Ok(None);
        }
        session.project().clone()
    };
    // Edits that were undone leave nothing to keep.
    if Project::load(project).is_ok_and(|saved| saved == edited) {
        return Ok(None);
    }
    let json = serde_json::to_vec_pretty(&edited)?;
    for number in 1..=1000 {
        let path = unsaved_path(project, number);
        let failed = || format!("cannot write the unsaved edits to {}", path.display());
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(&json)
                    .and_then(|()| file.sync_all())
                    .with_context(failed)?;
                return Ok(Some(path));
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err).with_context(failed),
        }
    }
    anyhow::bail!(
        "cannot write the unsaved edits beside {}: too many are there already",
        project.display()
    )
}

/// `name.unsaved.rust_motion.json` beside `name.rust_motion.json`, then `name.unsaved-2...`.
fn unsaved_path(project: &Path, number: u32) -> PathBuf {
    let name = project.file_name().unwrap_or_default().to_string_lossy();
    let split = name
        .strip_suffix(".rust_motion.json")
        .map(|stem| stem.len())
        .or_else(|| name.rfind('.').filter(|&at| at > 0))
        .unwrap_or(name.len());
    let (stem, extension) = name.split_at(split);
    let count = if number == 1 {
        String::new()
    } else {
        format!("-{number}")
    };
    project.with_file_name(format!("{stem}.unsaved{count}{extension}"))
}

/// The tools of `rust-motion mcp`, on the session the studio server shows.
struct LiveTools {
    state: StudioState,
    url: String,
    runtime: Handle,
    /// The newest revision up to which the agent has been shown every change.
    seen: AtomicU64,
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
                let ops = parse_ops(request.ops).map_err(session_error)?;
                let replaces = ops.iter().any(replaces_a_value);
                self.change(request.expected_revision, replaces, |session| {
                    session.apply_batch(ops, request.expected_revision)
                })
            }
            "project_undo" => {
                let request: RevisionRequest = parse(arguments)?;
                self.change(request.expected_revision, true, |session| {
                    session.undo(request.expected_revision)
                })
            }
            "project_redo" => {
                let request: RevisionRequest = parse(arguments)?;
                self.change(request.expected_revision, true, |session| {
                    session.redo(request.expected_revision)
                })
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
        let snapshot = self.state.snapshot();
        self.seen.store(snapshot.revision, Ordering::Relaxed);
        let mut project = project_json(&snapshot);
        project["preview_url"] = self.url.as_str().into();
        project["compositions"] = compositions();
        project
    }

    /// Change the session for the agent. A change that would take back or overwrite one the
    /// agent has not been shown is refused, unless the agent names the revision it means.
    fn change(
        &self,
        expected_revision: Option<u64>,
        overwrites: bool,
        apply: impl FnOnce(&mut EditSession) -> Result<SessionSnapshot, SessionError>,
    ) -> Result<Value, String> {
        let seen = self.seen.load(Ordering::Relaxed);
        let mut up_to_date = true;
        let result = self.state.edit(|session| {
            if expected_revision.is_none() {
                let current = session.revision();
                up_to_date = current == seen;
                if overwrites && !up_to_date {
                    return Err(SessionError::RevisionConflict {
                        expected: seen,
                        current,
                    });
                }
            }
            apply(session)
        });
        let snapshot = result.map_err(|err| match err {
            SessionError::RevisionConflict { expected, current } if expected_revision.is_none() => {
                format!(
                    "[conflict] someone else changed the project since revision {expected}, the \
                     last you were shown; it is at revision {current}. Call project_get to see the \
                     change, and do not undo or overwrite it unless the person wants that."
                )
            }
            err => session_error(err),
        })?;
        // On top of a change it has not been shown, the agent has still not been shown it.
        if up_to_date {
            self.seen.store(snapshot.revision, Ordering::Relaxed);
        }
        Ok(edited(&snapshot))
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

/// Whether an operation puts a whole value, built from a reading of it, in place of another.
fn replaces_a_value(op: &EditOp) -> bool {
    matches!(
        op,
        EditOp::ReplaceProject { .. }
            | EditOp::SetProps { .. }
            | EditOp::UpdateClip { props: Some(_), .. }
    )
}

/// The state after an edit, without the project, which can be large.
fn edited(snapshot: &SessionSnapshot) -> Value {
    json!({
        "revision": snapshot.revision,
        "dirty": snapshot.dirty,
        "can_undo": snapshot.can_undo,
        "can_redo": snapshot.can_redo,
    })
}

/// The built-in compositions and the props each reads.
fn compositions() -> Value {
    crate::built_in_registry()
        .ids()
        .into_iter()
        .map(|id| {
            let props: Vec<Value> = built_in_props(id)
                .iter()
                .map(|prop| {
                    let kind = match prop.kind {
                        PropKind::Color => "color",
                        _ => "string",
                    };
                    json!({ "name": prop.name, "type": kind, "default": prop.default })
                })
                .collect();
            json!({ "id": id, "props": props })
        })
        .collect()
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
    let code = err.code();
    match err {
        SessionError::FileChanged(path) => format!(
            "[{code}] {} changed on disk since it was loaded or saved. Saving with force discards \
             what was changed there: ask the person first.",
            path.display()
        ),
        err => format!("[{code}] {err}"),
    }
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
not from the project's composition and props. project_get lists the props each composition \
takes; other names are ignored. After a change in the browser that you have not read, \
replace_project, set_props and update_clip with props fail with [conflict]: call project_get and \
build them again. Pass expected_revision to fail with [conflict] unless the project is at that \
revision. The result is the new revision, without the project. Example: \
{\"ops\": [{\"op\": \"patch_props\", \"patch\": {\"title\": \"Hello\"}}]}";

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
        ToolDef::new(
            "project_get",
            "Read the project being edited: its revision, whether it has unsaved \
             changes (dirty), the file path, the preview URL for the person \
             watching, the built-in compositions with the props each takes (name, \
             type, default; a color is #rrggbb or #rrggbbaa) and the whole project.",
            json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false,
            }),
        ),
        ToolDef::new(
            "project_edit",
            EDIT_DESCRIPTION,
            json!({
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
        ),
        ToolDef::new(
            "project_undo",
            "Take back the newest change, which may be one the person made in the \
             browser. Without expected_revision it fails with [conflict] if the \
             person changed the project since you last read it.",
            only_revision.clone(),
        ),
        ToolDef::new(
            "project_redo",
            "Redo the change that undo took back, yours or the person's. Without \
             expected_revision it fails with [conflict] if the person changed the \
             project since you last read it.",
            only_revision,
        ),
        ToolDef::new(
            "project_save",
            "Write the project to the file given at launch; no other file can be \
             written. Fails with [file_changed] if that file was changed on disk \
             since it was read or saved; ask the person before using force then.",
            json!({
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
        ),
        ToolDef::new(
            "preview_frame",
            "Look at a frame of the project as it now is: a PNG from the CPU \
             reference renderer, the picture the browser preview shows. Only \
             built-in compositions are drawn and asset files are not read.",
            json!({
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
        ),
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
