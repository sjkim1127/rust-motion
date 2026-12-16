//! Optional Remotion compatibility commands.
//!
//! `rust-motion remotion ...` delegates bundling and rendering to the official
//! Remotion packages (`@remotion/bundler`, `@remotion/renderer`) installed in
//! the user's project. Rust Motion owns the command-line contract, structured
//! JSON output, progress lines and stable exit codes; Node.js and Remotion are
//! only required when these commands are used. The native Rust renderer is
//! not involved in this path.

use crate::args::{
    RemotionCommands, RemotionCompositionsArgs, RemotionRenderArgs, RemotionStillArgs,
    EXIT_GENERAL_ERROR, EXIT_MISSING_DEPENDENCY, EXIT_VALIDATION_ERROR,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

/// Node bridge source embedded in the CLI so a standalone binary works
/// without shipping a separate JavaScript package.
const BRIDGE_SCRIPT: &str = include_str!("remotion_bridge.mjs");

static BRIDGE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemotionErrorKind {
    Validation,
    MissingDependency,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotionError {
    kind: RemotionErrorKind,
    message: String,
}

impl RemotionError {
    fn validation(message: impl Into<String>) -> Self {
        Self {
            kind: RemotionErrorKind::Validation,
            message: message.into(),
        }
    }

    fn missing_dependency(message: impl Into<String>) -> Self {
        Self {
            kind: RemotionErrorKind::MissingDependency,
            message: message.into(),
        }
    }

    fn failed(message: impl Into<String>) -> Self {
        Self {
            kind: RemotionErrorKind::Failed,
            message: message.into(),
        }
    }

    pub fn kind(&self) -> RemotionErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn exit_code(&self) -> i32 {
        match self.kind {
            RemotionErrorKind::Validation => EXIT_VALIDATION_ERROR,
            RemotionErrorKind::MissingDependency => EXIT_MISSING_DEPENDENCY,
            RemotionErrorKind::Failed => EXIT_GENERAL_ERROR,
        }
    }
}

impl std::fmt::Display for RemotionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for RemotionError {}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct BridgePayload {
    command: String,
    entry: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    composition_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    input_props: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    crf: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    concurrency: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frame_start: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frame_end: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frame: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    browser_executable: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    log_level: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RemotionCompositionSummary {
    pub id: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration_in_frames: u32,
}

/// Result of a Remotion compatibility command: structured JSON for `--json`
/// and a concise human-readable summary.
#[derive(Debug, Clone, PartialEq)]
pub struct RemotionOutput {
    pub json: Value,
    pub human: String,
}

struct TempBridgeScript {
    path: PathBuf,
}

impl Drop for TempBridgeScript {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn resolve_node_bin(node: &str) -> String {
    if node == "node" {
        if let Ok(overridden) = std::env::var("RUST_MOTION_NODE_BIN") {
            if !overridden.trim().is_empty() {
                return overridden;
            }
        }
    }
    node.to_string()
}

fn materialize_bridge_script() -> Result<(PathBuf, Option<TempBridgeScript>), RemotionError> {
    if let Some(path) = std::env::var_os("RUST_MOTION_REMOTION_BRIDGE") {
        let path = PathBuf::from(path);
        if !path.is_file() {
            return Err(RemotionError::missing_dependency(format!(
                "RUST_MOTION_REMOTION_BRIDGE does not point to a file: {}",
                path.display()
            )));
        }
        return Ok((path, None));
    }
    let nonce = BRIDGE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "rust-motion-remotion-bridge-{}-{nanos}-{nonce}.mjs",
        std::process::id()
    ));
    std::fs::write(&path, BRIDGE_SCRIPT).map_err(|error| {
        RemotionError::failed(format!(
            "failed to write temporary Remotion bridge script to {}: {error}",
            path.display()
        ))
    })?;
    Ok((path.clone(), Some(TempBridgeScript { path: path.clone() })))
}

fn canonical_entry(entry: &Path) -> Result<String, RemotionError> {
    let canonical = std::fs::canonicalize(entry).map_err(|error| {
        RemotionError::validation(format!(
            "Remotion entry point {} was not found or cannot be read: {error}",
            entry.display()
        ))
    })?;
    if !canonical.is_file() {
        return Err(RemotionError::validation(format!(
            "Remotion entry point is not a file: {}",
            entry.display()
        )));
    }
    Ok(canonical.to_string_lossy().into_owned())
}

fn read_input_props(props: Option<&Path>) -> Result<Value, RemotionError> {
    let Some(path) = props else {
        return Ok(serde_json::json!({}));
    };
    let text = std::fs::read_to_string(path).map_err(|error| {
        RemotionError::validation(format!(
            "props file {} could not be read: {error}",
            path.display()
        ))
    })?;
    let value: Value = serde_json::from_str(&text).map_err(|error| {
        RemotionError::validation(format!(
            "props file {} is not valid JSON: {error}",
            path.display()
        ))
    })?;
    if !value.is_object() {
        return Err(RemotionError::validation(format!(
            "props file {} must contain a JSON object",
            path.display()
        )));
    }
    Ok(value)
}

fn resolve_browser_executable(path: Option<&PathBuf>) -> Result<Option<String>, RemotionError> {
    let Some(path) = path else {
        return Ok(None);
    };
    let canonical = std::fs::canonicalize(path).map_err(|error| {
        RemotionError::validation(format!(
            "browser executable {} was not found or cannot be read: {error}",
            path.display()
        ))
    })?;
    if !canonical.is_file() {
        return Err(RemotionError::validation(format!(
            "browser executable is not a file: {}",
            path.display()
        )));
    }
    Ok(Some(canonical.to_string_lossy().into_owned()))
}

fn normalize_log_level(log_level: Option<&String>) -> Option<String> {
    log_level
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
}

fn validate_output_path(output: &Path) -> Result<String, RemotionError> {
    let text = output.to_string_lossy().into_owned();
    if text.trim().is_empty() {
        return Err(RemotionError::validation("--output must not be empty"));
    }
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| {
                RemotionError::validation(format!(
                    "output directory {} could not be created: {error}",
                    parent.display()
                ))
            })?;
        }
    }
    Ok(text)
}

fn infer_still_image_format(
    explicit: Option<&String>,
    output: &Path,
) -> Result<String, RemotionError> {
    if let Some(value) = explicit {
        let normalized = value.trim().to_ascii_lowercase();
        return match normalized.as_str() {
            "png" => Ok("png".into()),
            "jpeg" | "jpg" => Ok("jpeg".into()),
            "webp" => Ok("webp".into()),
            other => Err(RemotionError::validation(format!(
                "unsupported still image format '{other}'; use png, jpeg or webp"
            ))),
        };
    }
    let extension = output
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "jpg" | "jpeg" => Ok("jpeg".into()),
        "webp" => Ok("webp".into()),
        _ => Ok("png".into()),
    }
}

fn compositions_payload(args: &RemotionCompositionsArgs) -> Result<BridgePayload, RemotionError> {
    Ok(BridgePayload {
        command: "compositions".into(),
        entry: canonical_entry(&args.entry)?,
        composition_id: None,
        output: None,
        input_props: read_input_props(args.props.as_deref())?,
        codec: None,
        crf: None,
        concurrency: None,
        frame_start: None,
        frame_end: None,
        frame: None,
        image_format: None,
        browser_executable: resolve_browser_executable(args.browser_executable.as_ref())?,
        log_level: normalize_log_level(args.log_level.as_ref()),
    })
}

fn render_payload(args: &RemotionRenderArgs) -> Result<BridgePayload, RemotionError> {
    if args.composition.trim().is_empty() {
        return Err(RemotionError::validation("--composition must not be empty"));
    }
    if let (Some(start), Some(end)) = (args.frame_start, args.frame_end) {
        if end < start {
            return Err(RemotionError::validation(
                "--frame-end must be greater than or equal to --frame-start",
            ));
        }
    }
    if args.concurrency == Some(0) {
        return Err(RemotionError::validation(
            "--concurrency must be greater than zero",
        ));
    }
    let codec = args.codec.trim().to_ascii_lowercase();
    if codec.is_empty() {
        return Err(RemotionError::validation("--codec must not be empty"));
    }
    Ok(BridgePayload {
        command: "render".into(),
        entry: canonical_entry(&args.entry)?,
        composition_id: Some(args.composition.clone()),
        output: Some(validate_output_path(&args.output)?),
        input_props: read_input_props(args.props.as_deref())?,
        codec: Some(codec),
        crf: args.crf,
        concurrency: args.concurrency,
        frame_start: args.frame_start,
        frame_end: args.frame_end,
        frame: None,
        image_format: None,
        browser_executable: resolve_browser_executable(args.browser_executable.as_ref())?,
        log_level: normalize_log_level(args.log_level.as_ref()),
    })
}

fn still_payload(args: &RemotionStillArgs) -> Result<BridgePayload, RemotionError> {
    if args.composition.trim().is_empty() {
        return Err(RemotionError::validation("--composition must not be empty"));
    }
    let output = validate_output_path(&args.output)?;
    let image_format = infer_still_image_format(args.image_format.as_ref(), &args.output)?;
    Ok(BridgePayload {
        command: "still".into(),
        entry: canonical_entry(&args.entry)?,
        composition_id: Some(args.composition.clone()),
        output: Some(output),
        input_props: read_input_props(args.props.as_deref())?,
        codec: None,
        crf: None,
        concurrency: None,
        frame_start: None,
        frame_end: None,
        frame: Some(args.frame),
        image_format: Some(image_format),
        browser_executable: resolve_browser_executable(args.browser_executable.as_ref())?,
        log_level: normalize_log_level(args.log_level.as_ref()),
    })
}

fn print_progress_event(event: &Value) {
    let rendered = event
        .get("renderedFrames")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total = event
        .get("totalFrames")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let progress = event
        .get("progress")
        .and_then(Value::as_f64)
        .unwrap_or_else(|| {
            if total > 0 {
                rendered as f64 / total as f64
            } else {
                0.0
            }
        });
    eprintln!(
        "[*] [Rust Motion Progress] {rendered} / {total} frames ({:.1}%)...",
        progress.clamp(0.0, 1.0) * 100.0
    );
}

fn run_bridge(node: &str, payload: &BridgePayload) -> Result<Value, RemotionError> {
    let payload_json = serde_json::to_string(payload).map_err(|error| {
        RemotionError::failed(format!(
            "failed to serialize the Remotion bridge request: {error}"
        ))
    })?;
    let (bridge_path, _guard) = materialize_bridge_script()?;
    let node_bin = resolve_node_bin(node);

    let mut command = Command::new(&node_bin);
    command
        .arg(&bridge_path)
        .arg(&payload_json)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().map_err(|error| {
        RemotionError::missing_dependency(format!(
            "could not run Node.js binary \"{node_bin}\": {error}. \
             Install Node.js 18 or newer and make sure it is on PATH, or pass --node <PATH>."
        ))
    })?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| RemotionError::failed("failed to capture Remotion bridge stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| RemotionError::failed("failed to capture Remotion bridge stderr"))?;

    let stderr_tail: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    let stderr_tail_reader = Arc::clone(&stderr_tail);
    let stderr_thread = thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            eprintln!("{line}");
            if let Ok(mut tail) = stderr_tail_reader.lock() {
                if tail.len() >= 20 {
                    tail.pop_front();
                }
                tail.push_back(line);
            }
        }
    });

    let mut result = None;
    let mut bridge_error: Option<(String, String)> = None;
    for line in BufReader::new(stdout).lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stderr_thread.join();
                return Err(RemotionError::failed(format!(
                    "failed to read Remotion bridge output: {error}"
                )));
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(event) = serde_json::from_str::<Value>(trimmed) else {
            eprintln!("{line}");
            continue;
        };
        match event.get("type").and_then(Value::as_str) {
            Some("progress") => print_progress_event(&event),
            Some("stage") => {
                if let Some(message) = event.get("message").and_then(Value::as_str) {
                    eprintln!("[*] [Remotion] {message}");
                }
            }
            Some("result") => {
                result = Some(event);
            }
            Some("error") => {
                let code = event
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("failed")
                    .to_string();
                let message = event
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Remotion bridge reported an error")
                    .to_string();
                bridge_error = Some((code, message));
            }
            _ => {}
        }
    }

    let status = child.wait().map_err(|error| {
        RemotionError::failed(format!("failed to wait for the Remotion bridge: {error}"))
    })?;
    let _ = stderr_thread.join();

    if let Some((code, message)) = bridge_error {
        return Err(match code.as_str() {
            "missing_dependency" => RemotionError::missing_dependency(message),
            "validation" => RemotionError::validation(message),
            _ => RemotionError::failed(message),
        });
    }
    if !status.success() {
        let tail = stderr_tail
            .lock()
            .map(|lines| lines.iter().cloned().collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        let detail = if tail.trim().is_empty() {
            format!("Remotion bridge exited with {status}")
        } else {
            format!("Remotion bridge exited with {status}:\n{tail}")
        };
        return Err(RemotionError::failed(detail));
    }
    result.ok_or_else(|| {
        RemotionError::failed("Remotion bridge exited successfully without a result event")
    })
}

fn parse_composition(value: &Value) -> Result<RemotionCompositionSummary, RemotionError> {
    serde_json::from_value(value.clone()).map_err(|error| {
        RemotionError::failed(format!(
            "Remotion returned an unexpected composition payload: {error}"
        ))
    })
}

fn execute_bridge(node: &str, payload: &BridgePayload) -> Result<RemotionOutput, RemotionError> {
    let result = run_bridge(node, payload)?;
    match payload.command.as_str() {
        "compositions" => {
            let compositions_value = result.get("compositions").ok_or_else(|| {
                RemotionError::failed("Remotion bridge result is missing 'compositions'")
            })?;
            let compositions: Vec<RemotionCompositionSummary> =
                serde_json::from_value(compositions_value.clone()).map_err(|error| {
                    RemotionError::failed(format!(
                        "Remotion returned an unexpected compositions payload: {error}"
                    ))
                })?;
            let human = if compositions.is_empty() {
                "No Remotion compositions found.".to_string()
            } else {
                compositions
                    .iter()
                    .map(|composition| {
                        format!(
                            "{}  {}x{} @ {} fps, {} frames",
                            composition.id,
                            composition.width,
                            composition.height,
                            composition.fps,
                            composition.duration_in_frames
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok(RemotionOutput {
                json: serde_json::json!({
                    "ok": true,
                    "remotion": true,
                    "compositions": compositions,
                }),
                human,
            })
        }
        "render" => {
            let output = result
                .get("output")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    RemotionError::failed("Remotion bridge result is missing 'output'")
                })?;
            let composition = parse_composition(result.get("composition").ok_or_else(|| {
                RemotionError::failed("Remotion bridge result is missing 'composition'")
            })?)?;
            let codec = result
                .get("codec")
                .and_then(Value::as_str)
                .unwrap_or(payload.codec.as_deref().unwrap_or("h264"));
            let frames = result
                .get("frames")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    RemotionError::failed("Remotion bridge result is missing 'frames'")
                })?;
            Ok(RemotionOutput {
                json: serde_json::json!({
                    "ok": true,
                    "remotion": true,
                    "output": output,
                    "composition": composition,
                    "codec": codec,
                    "frames": frames,
                }),
                human: format!(
                    "Rendered Remotion composition \"{}\" to {} ({}x{} @ {} fps, {} frames, {}).",
                    composition.id,
                    output,
                    composition.width,
                    composition.height,
                    composition.fps,
                    frames,
                    codec
                ),
            })
        }
        "still" => {
            let output = result
                .get("output")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    RemotionError::failed("Remotion bridge result is missing 'output'")
                })?;
            let composition = parse_composition(result.get("composition").ok_or_else(|| {
                RemotionError::failed("Remotion bridge result is missing 'composition'")
            })?)?;
            let frame = result.get("frame").and_then(Value::as_u64).ok_or_else(|| {
                RemotionError::failed("Remotion bridge result is missing 'frame'")
            })?;
            let image_format = result
                .get("imageFormat")
                .and_then(Value::as_str)
                .unwrap_or("png");
            Ok(RemotionOutput {
                json: serde_json::json!({
                    "ok": true,
                    "remotion": true,
                    "output": output,
                    "composition": composition,
                    "frame": frame,
                    "imageFormat": image_format,
                }),
                human: format!(
                    "Rendered Remotion still \"{}\" frame {} to {} ({}).",
                    composition.id, frame, output, image_format
                ),
            })
        }
        other => Err(RemotionError::failed(format!(
            "unknown Remotion bridge command in result: {other}"
        ))),
    }
}

/// Execute one `rust-motion remotion ...` subcommand.
pub fn execute_remotion(
    node: &str,
    command: &RemotionCommands,
) -> Result<RemotionOutput, RemotionError> {
    let payload = match command {
        RemotionCommands::Compositions(args) => compositions_payload(args)?,
        RemotionCommands::Render(args) => render_payload(args)?,
        RemotionCommands::Still(args) => still_payload(args)?,
    };
    execute_bridge(node, &payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn common_args(entry: PathBuf) -> RemotionCompositionsArgs {
        RemotionCompositionsArgs {
            entry,
            props: None,
            browser_executable: None,
            log_level: None,
        }
    }

    fn fixture_entry() -> (PathBuf, PathBuf) {
        let nonce = BRIDGE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rust-motion-remotion-unit-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("index.ts");
        std::fs::write(&entry, "export {};").unwrap();
        (dir, entry)
    }

    #[test]
    fn compositions_payload_serializes_camel_case() {
        let (dir, entry) = fixture_entry();
        let payload = compositions_payload(&common_args(entry)).unwrap();
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["command"], "compositions");
        assert_eq!(json["inputProps"], serde_json::json!({}));
        assert!(json.get("compositionId").is_none());
        assert!(json["entry"].as_str().unwrap().ends_with("index.ts"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn render_payload_validates_and_maps_fields() {
        let (dir, entry) = fixture_entry();
        let props_path = dir.join("props.json");
        std::fs::write(&props_path, r#"{"title":"Demo"}"#).unwrap();
        let output = dir.join("out").join("video.mp4");
        let payload = render_payload(&RemotionRenderArgs {
            entry,
            composition: "Demo".into(),
            output,
            props: Some(props_path),
            codec: "H264".into(),
            crf: Some(21),
            concurrency: Some(2),
            frame_start: Some(10),
            frame_end: Some(20),
            browser_executable: None,
            log_level: Some("Verbose".into()),
        })
        .unwrap();
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["command"], "render");
        assert_eq!(json["compositionId"], "Demo");
        assert_eq!(json["codec"], "h264");
        assert_eq!(json["crf"], 21);
        assert_eq!(json["concurrency"], 2);
        assert_eq!(json["frameStart"], 10);
        assert_eq!(json["frameEnd"], 20);
        assert_eq!(json["inputProps"]["title"], "Demo");
        assert_eq!(json["logLevel"], "verbose");
        assert!(dir.join("out").is_dir());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn render_payload_rejects_bad_inputs() {
        let (dir, entry) = fixture_entry();
        let missing = dir.join("missing.tsx");
        let err = compositions_payload(&common_args(missing)).unwrap_err();
        assert_eq!(err.kind(), RemotionErrorKind::Validation);
        assert!(err.message().contains("not found"));

        let bad_props = dir.join("bad.json");
        std::fs::write(&bad_props, "[1, 2]").unwrap();
        let err = render_payload(&RemotionRenderArgs {
            entry: entry.clone(),
            composition: "Demo".into(),
            output: dir.join("out.mp4"),
            props: Some(bad_props),
            codec: "h264".into(),
            crf: None,
            concurrency: None,
            frame_start: None,
            frame_end: None,
            browser_executable: None,
            log_level: None,
        })
        .unwrap_err();
        assert!(err.message().contains("JSON object"));

        let err = render_payload(&RemotionRenderArgs {
            entry,
            composition: "Demo".into(),
            output: dir.join("out.mp4"),
            props: None,
            codec: "h264".into(),
            crf: None,
            concurrency: None,
            frame_start: Some(20),
            frame_end: Some(10),
            browser_executable: None,
            log_level: None,
        })
        .unwrap_err();
        assert!(err.message().contains("--frame-end"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn still_payload_infers_image_format_from_extension() {
        let (dir, entry) = fixture_entry();
        let payload = still_payload(&RemotionStillArgs {
            entry: entry.clone(),
            composition: "Demo".into(),
            output: dir.join("still.jpg"),
            props: None,
            frame: 3,
            image_format: None,
            browser_executable: None,
            log_level: None,
        })
        .unwrap();
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["imageFormat"], "jpeg");
        assert_eq!(json["frame"], 3);

        let payload = still_payload(&RemotionStillArgs {
            entry,
            composition: "Demo".into(),
            output: dir.join("still.png"),
            props: None,
            frame: 0,
            image_format: Some("webp".into()),
            browser_executable: None,
            log_level: None,
        })
        .unwrap();
        assert_eq!(
            serde_json::to_value(&payload).unwrap()["imageFormat"],
            "webp"
        );

        let err = still_payload(&RemotionStillArgs {
            entry: dir.join("index.ts"),
            composition: "Demo".into(),
            output: dir.join("still.png"),
            props: None,
            frame: 0,
            image_format: Some("gif".into()),
            browser_executable: None,
            log_level: None,
        })
        .unwrap_err();
        assert_eq!(err.kind(), RemotionErrorKind::Validation);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_node_binary_is_a_missing_dependency() {
        let (dir, entry) = fixture_entry();
        let payload = compositions_payload(&common_args(entry)).unwrap();
        let err = run_bridge(&dir.join("no-such-node").to_string_lossy(), &payload).unwrap_err();
        assert_eq!(err.kind(), RemotionErrorKind::MissingDependency);
        assert_eq!(err.exit_code(), EXIT_MISSING_DEPENDENCY);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn error_codes_map_to_exit_codes() {
        assert_eq!(
            RemotionError::validation("bad").exit_code(),
            EXIT_VALIDATION_ERROR
        );
        assert_eq!(
            RemotionError::missing_dependency("missing").exit_code(),
            EXIT_MISSING_DEPENDENCY
        );
        assert_eq!(
            RemotionError::failed("failed").exit_code(),
            EXIT_GENERAL_ERROR
        );
    }
}
