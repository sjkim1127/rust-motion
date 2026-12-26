//! MCP Tool definitions and execution dispatch.

use crate::args::Args;
use crate::preview::PREVIEW_LIMITATIONS;
use crate::session::{ColorGradeParams, McpSession};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use rust_motion_project::nle::TrackKind;
use rust_motion_project::AssetKind;
use serde_json::{json, Value};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, PoisonError};

/// Metadata describing an MCP tool.
///
/// MCP can say more about a tool than this, so it is built with [`ToolDef::new`],
///
/// ```
/// use rust_motion_mcp::tools::ToolDef;
///
/// let tool = ToolDef::new("echo", "Give back the arguments.", serde_json::json!({}));
/// assert_eq!(tool.name, "echo");
/// ```
///
/// and not from its fields, which may gain others:
///
/// ```compile_fail,E0639
/// use rust_motion_mcp::tools::ToolDef;
///
/// let tool = ToolDef {
///     name: "echo",
///     description: "Give back the arguments.",
///     input_schema: serde_json::json!({}),
/// };
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
}

impl ToolDef {
    /// A tool by its name, what an agent is told about it and the JSON Schema of its arguments.
    pub fn new(name: &'static str, description: &'static str, input_schema: Value) -> Self {
        Self {
            name,
            description,
            input_schema,
        }
    }
}

/// Returned by `render_composition`, which is not connected to the renderer yet.
pub const RENDER_UNSUPPORTED: &str = "render_composition is not implemented yet: no video was \
rendered and nothing was written. The rust-motion CLI does not composite this timeline's media \
assets either.";

/// All MCP tools exposed by the video/audio editing server.
pub fn get_tools() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "project_create",
            description: "Initialize a new video production project with canvas dimensions, fps, and duration.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Project title" },
                    "width": { "type": "integer", "default": 1920, "description": "Canvas width in pixels" },
                    "height": { "type": "integer", "default": 1080, "description": "Canvas height in pixels" },
                    "fps": { "type": "number", "default": 30.0, "description": "Timeline frames per second" },
                    "duration_secs": { "type": "number", "default": 10.0, "description": "Composition duration in seconds" }
                },
                "required": ["name"]
            }),
        },
        ToolDef {
            name: "timeline_add_track",
            description: "Add a track (video, audio, title/caption, adjustment) to the NLE timeline.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "track_type": { "type": "string", "enum": ["video", "audio", "title", "adjustment"], "description": "Type of track" },
                    "name": { "type": "string", "description": "User-facing track label" }
                },
                "required": ["track_type", "name"]
            }),
        },
        ToolDef {
            name: "asset_import",
            description: "Register a local media file inside the server's media root so clips can use it. Images and videos are checked to decode (video must be a codec the built-in decoders read); audio is only checked to exist. SVG is not supported. Requires a project.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File path, absolute or relative to the media root (by default the server's working directory, unless that is the file system root)" },
                    "kind": { "type": "string", "enum": ["image", "video", "audio"], "description": "Media type" },
                    "asset_id": { "type": "string", "description": "Optional ID; derived from the file name when omitted" }
                },
                "required": ["path", "kind"]
            }),
        },
        ToolDef {
            name: "clip_insert",
            description: "Insert a video, audio, or title clip at a precise timeline offset.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "track_id": { "type": "string", "description": "Target track ID" },
                    "name": { "type": "string", "description": "Clip label" },
                    "start_secs": { "type": "number", "description": "Timeline start position in seconds" },
                    "duration_secs": { "type": "number", "description": "Clip duration in seconds" },
                    "asset_id": { "type": "string", "description": "ID returned by asset_import; omit for a clip without media" }
                },
                "required": ["track_id", "name", "start_secs", "duration_secs"]
            }),
        },
        ToolDef {
            name: "clip_trim",
            description: "Trim clip in-point or out-point without moving other timeline elements.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "clip_id": { "type": "string", "description": "ID of clip to trim" },
                    "edge_in": { "type": "boolean", "description": "True to trim in-point (head), false for out-point (tail)" },
                    "new_time_secs": { "type": "number", "description": "New edge time in seconds" }
                },
                "required": ["clip_id", "edge_in", "new_time_secs"]
            }),
        },
        ToolDef {
            name: "clip_split",
            description: "Split an existing clip into two distinct clips at the given timeline time offset.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "clip_id": { "type": "string", "description": "ID of clip to split" },
                    "split_time_secs": { "type": "number", "description": "Timeline cut position in seconds" }
                },
                "required": ["clip_id", "split_time_secs"]
            }),
        },
        ToolDef {
            name: "color_grade_apply",
            description: "Apply professional color grading (exposure, contrast, saturation, gamma, 3D LUT cube) to a clip.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "clip_id": { "type": "string", "description": "Target clip ID" },
                    "exposure": { "type": "number", "minimum": -5.0, "maximum": 5.0, "description": "Exposure EV adjustment (-5.0..+5.0)" },
                    "contrast": { "type": "number", "description": "Contrast scale factor (0.5..2.0)" },
                    "saturation": { "type": "number", "description": "Color saturation scale factor (0.0..2.0)" },
                    "gamma": { "type": "number", "description": "Gamma curve correction (0.5..2.0)" },
                    "lut_cube": { "type": "string", "description": "Optional 3D LUT as .cube file content (preset names are not supported)" }
                },
                "required": ["clip_id"]
            }),
        },
        ToolDef {
            name: "subtitles_generate",
            description: "Add a timed plain-text caption clip to a track. Animated caption styles are not implemented.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "track_id": { "type": "string", "description": "Track ID" },
                    "text": { "type": "string", "description": "Subtitle text" },
                    "start_secs": { "type": "number", "description": "Start timestamp in seconds" },
                    "duration_secs": { "type": "number", "description": "Duration in seconds" },
                    "style": { "type": "string", "enum": ["plain"], "default": "plain", "description": "Only plain captions are supported" }
                },
                "required": ["track_id", "text", "start_secs", "duration_secs"]
            }),
        },
        ToolDef {
            name: "preview_frame",
            description: "Preview the timeline at a timestamp as a base64 PNG: decoded image and video assets, colored placeholder blocks for clips without an asset, and plain caption text. It is not the final render; the result lists its limitations.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "time_secs": { "type": "number", "default": 0.0, "description": "Timeline playhead position in seconds" },
                    "width": { "type": "integer", "default": 640, "description": "Preview width in pixels" },
                    "height": { "type": "integer", "default": 360, "description": "Preview height in pixels" }
                }
            }),
        },
        ToolDef {
            name: "scene3d_create",
            description: "Create (or replace) the session's 3D scene from a declarative JSON document and return facts about it. Units are meters, +Y is up, front views look from +Z. Give nodes ids and shapes (box size [w,h,d], sphere radius, cylinder radius+height, torus major_radius+minor_radius, plane width+depth, gltf path inside the media root) and position them by relation instead of coordinates: place {\"on\": id} rests a node on another, place {\"next_to\": id, \"side\": left|right|front|back, \"gap\": meters} stands it beside one. Without a camera, the camera frames every node with a 10% margin; camera.frame {targets, margin, view: front|back|left|right|top|three_quarter} frames chosen nodes. The result reports each node's world bounds, screen box and whether it is in frame, plus bounding-box interpenetrations (the first 1000 pairs; the notes give the total when there are more). Errors start with a code such as [missing_id], [relation_cycle] or [empty_bounds]. Returns facts, not a picture; call scene3d_render to see the scene.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "document": {
                        "type": "object",
                        "description": "Scene document: {version?: 1, viewport?: {width, height}, background?: css color, camera?: {fov_y_deg?, near?, far?, frame?: {targets?, margin?, view?} | position+target}, lights?: [{type: ambient|directional|point, ...}], nodes: [{id, shape: {type, ...}, material?: {color?, metallic?, roughness?}, position?: [x,y,z], rotation_deg?: [x,y,z], scale?: number|[x,y,z], place?: {on, offset?: [dx,dz]} | {next_to, side, gap?}}]}. Unknown fields are rejected."
                    }
                },
                "required": ["document"]
            }),
        },
        ToolDef {
            name: "scene3d_apply",
            description: "Apply edits to the 3D scene as one transaction: either every operation applies and the result resolves, or nothing changes and the error names the failing operation. Operations: {op: add, node}, {op: remove, id}, {op: set, id, path: dotted field such as material.color or shape.radius, value (null clears)}, {op: place, id, on, offset?}, {op: next_to, id, target, side, gap?}, {op: frame_camera, targets?, margin?, view?}, {op: set_camera, position, target, fov_y_deg?}. Returns the new facts and the ids that were added, moved or resized, or removed.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "ops": { "type": "array", "items": { "type": "object" }, "description": "Operations, applied in order" }
                },
                "required": ["ops"]
            }),
        },
        ToolDef {
            name: "scene3d_inspect",
            description: "Report facts about the current 3D scene: camera, each node's world bounds, size, screen box, frame coverage and clipping, the ids not fully in frame, and bounding-box interpenetrations (the first 1000 pairs; the notes give the total when there are more). Occlusion is not computed.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "include_document": { "type": "boolean", "default": false, "description": "Also return the current document" }
                }
            }),
        },
        ToolDef {
            name: "scene3d_render",
            description: "Draw the current 3D scene and return it as a PNG, so that you can look at it. It uses the CPU preview renderer, which is rough: flat shading, no shadows and visible seams. It paints whole faces from far to near, so a floor or another large face can hide objects on it, and it leaves out a face with a corner behind the camera or outside its near and far planes. An object missing from the picture may still be in the scene: check positions and framing with scene3d_inspect.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "max_side": { "type": "integer", "default": 1280, "minimum": 64, "maximum": 4096, "description": "Longest side of the picture in pixels. The viewport's shape is kept, and a smaller viewport is not enlarged." }
                }
            }),
        },
        ToolDef {
            name: "render_composition",
            description: "NOT IMPLEMENTED: always returns an error without rendering or writing any file.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "output_path": { "type": "string", "description": "Destination file path (.mp4, .webm, .mov)" },
                    "codec": { "type": "string", "default": "h264", "description": "Video encoder codec" },
                    "crf": { "type": "integer", "default": 18, "description": "Constant Rate Factor quality (0-51)" },
                    "fps": { "type": "number", "description": "Optional output frame rate override" }
                },
                "required": ["output_path"]
            }),
        },
    ]
}

/// Run a tool so that a panic fails that call instead of ending the server.
fn contained(name: &str, tool: impl FnOnce() -> Result<Value, String>) -> Result<Value, String> {
    catch_unwind(AssertUnwindSafe(tool)).unwrap_or_else(|panic| {
        let reason = panic
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("no message");
        Err(format!("{name} failed inside the server: {reason}"))
    })
}

/// Execute an MCP tool call against the session.
pub fn execute_tool(
    session: &Arc<Mutex<McpSession>>,
    name: &str,
    args: Value,
) -> Result<Value, String> {
    let args = Args::new(args)?;
    contained(name, || {
        // A panic poisons the lock. The session is still there, and refusing it
        // would fail every call after the one that panicked.
        let mut sess = session.lock().unwrap_or_else(PoisonError::into_inner);
        run_tool(&mut sess, name, &args)
    })
}

fn run_tool(sess: &mut McpSession, name: &str, args: &Args) -> Result<Value, String> {
    match name {
        "project_create" => {
            let p_name = args.str("name")?;
            let width = args.opt_u32("width")?.unwrap_or(1920);
            let height = args.opt_u32("height")?.unwrap_or(1080);
            let fps = args.opt_f64("fps")?.unwrap_or(30.0);
            let duration_secs = args.opt_f64("duration_secs")?.unwrap_or(10.0);

            let res = sess.create_project(p_name, width, height, fps, duration_secs)?;
            Ok(json!({ "status": "ok", "message": res }))
        }
        "timeline_add_track" => {
            let t_type = args.str("track_type")?;
            let t_name = args.str("name")?;

            let kind = match t_type.to_ascii_lowercase().as_str() {
                "video" => TrackKind::Video,
                "audio" => TrackKind::Audio,
                "title" => TrackKind::Title,
                "adjustment" => TrackKind::Adjustment,
                _ => return Err(format!("unknown track_type '{t_type}'")),
            };

            let track_id = sess.add_track(kind, t_name)?;
            Ok(json!({ "status": "ok", "track_id": track_id }))
        }
        "asset_import" => {
            let path = args.str("path")?;
            let kind = match args.str("kind")? {
                "image" => AssetKind::Image,
                "video" => AssetKind::Video,
                "audio" => AssetKind::Audio,
                other => return Err(format!("unsupported 'kind': '{other}'")),
            };
            let asset = sess.import_asset(path, kind, args.opt_str("asset_id")?)?;
            Ok(json!({ "status": "ok", "asset_id": asset.id, "path": asset.path }))
        }
        "clip_insert" => {
            let track_id = args.str("track_id")?;
            let c_name = args.str("name")?;
            let start = args.f64("start_secs")?;
            let dur = args.f64("duration_secs")?;
            let asset_id = args.opt_str("asset_id")?.map(str::to_string);

            let clip_id = sess.insert_clip(track_id, c_name, start, dur, asset_id)?;
            Ok(json!({ "status": "ok", "clip_id": clip_id }))
        }
        "clip_trim" => {
            let clip_id = args.str("clip_id")?;
            let edge_in = args.bool("edge_in")?;
            let new_time = args.f64("new_time_secs")?;

            let res = sess.trim_clip(clip_id, edge_in, new_time)?;
            Ok(json!({ "status": "ok", "message": res }))
        }
        "clip_split" => {
            let clip_id = args.str("clip_id")?;
            let split_time = args.f64("split_time_secs")?;

            let (c1, c2) = sess.split_clip(clip_id, split_time)?;
            Ok(json!({ "status": "ok", "clip1": c1, "clip2": c2 }))
        }
        "color_grade_apply" => {
            let clip_id = args.str("clip_id")?;
            let params = ColorGradeParams {
                exposure: args.opt_f32("exposure")?,
                contrast: args.opt_f32("contrast")?,
                saturation: args.opt_f32("saturation")?,
                gamma: args.opt_f32("gamma")?,
                lut_cube: args.opt_str("lut_cube")?.map(str::to_string),
            };

            let res = sess.apply_color_grade(clip_id, params)?;
            Ok(json!({ "status": "ok", "message": res }))
        }
        "subtitles_generate" => {
            let track_id = args.str("track_id")?;
            let text = args.str("text")?;
            let start = args.f64("start_secs")?;
            let dur = args.f64("duration_secs")?;
            if let Some(style) = args.opt_str("style")? {
                if style != "plain" {
                    return Err(format!(
                        "unsupported 'style': '{style}' is not implemented; only 'plain' captions are available"
                    ));
                }
            }

            let clip_id = sess.insert_caption(track_id, text, start, dur)?;
            Ok(json!({ "status": "ok", "clip_id": clip_id, "text": text, "style": "plain" }))
        }
        "preview_frame" => {
            let time_secs = args.opt_f64("time_secs")?.unwrap_or(0.0);
            let width = args.opt_u32("width")?.unwrap_or(640);
            let height = args.opt_u32("height")?.unwrap_or(360);

            let preview = sess.render_frame_preview(time_secs, width, height)?;

            Ok(json!({
                "status": "ok",
                "preview_kind": preview.kind,
                "limitations": PREVIEW_LIMITATIONS,
                "media_clips": preview.media_clips,
                "placeholder_clips": preview.placeholder_clips,
                "omitted_clips": preview.omitted_clips,
                "time_secs": time_secs,
                "frame_number": preview.frame,
                "image_data_url": preview.data_url
            }))
        }
        "scene3d_create" => {
            let document = args.value("document").ok_or("missing 'document'")?.clone();
            let report = sess.scene3d_create(document)?;
            Ok(json!({ "status": "ok", "report": report }))
        }
        "scene3d_apply" => {
            let ops = args.value("ops").ok_or("missing 'ops'")?.clone();
            let (report, changed, removed) = sess.scene3d_apply(ops)?;
            Ok(json!({ "status": "ok", "changed": changed, "removed": removed, "report": report }))
        }
        "scene3d_inspect" => {
            let include_document = args.opt_bool("include_document")?.unwrap_or(false);
            sess.scene3d_inspect(include_document)
        }
        "scene3d_render" => {
            let max_side = args.opt_u32("max_side")?.unwrap_or(1280);
            let picture = sess.scene3d_render(max_side)?;
            Ok(json!({
                "status": "ok",
                "width": picture.width,
                "height": picture.height,
                "image_data_url": format!("data:image/png;base64,{}", BASE64.encode(&picture.png)),
            }))
        }
        "render_composition" => {
            // Validate the request anyway, so that callers learn about bad input first.
            let output_path = args.str("output_path")?;
            if output_path.trim().is_empty() {
                return Err("invalid 'output_path': must not be empty".to_string());
            }
            args.opt_str("codec")?;
            if let Some(crf) = args.opt_u32("crf")? {
                if crf > 51 {
                    return Err(format!("invalid 'crf': {crf} is outside 0..=51"));
                }
            }
            if let Some(fps) = args.opt_f64("fps")? {
                if fps <= 0.0 {
                    return Err(format!("invalid 'fps': {fps} must be positive"));
                }
            }
            Err(RENDER_UNSUPPORTED.to_string())
        }
        _ => Err(format!("unknown tool '{name}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panicking_tool_fails_its_own_call() {
        let error = contained("scene3d_render", || panic!("index out of range")).unwrap_err();

        assert!(error.contains("scene3d_render"), "{error}");
        assert!(error.contains("index out of range"), "{error}");
    }
}
